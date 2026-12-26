#![allow(
    unsafe_code,
    reason = "POSIX flock, geteuid, and kill syscalls for local host endpoint locking and liveness"
)]
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(super) const STATUS_VERSION: u16 = 2;
const LOCAL_INPUT_CLIENT_PROTOCOL_VERSION: u16 = 5;
pub(super) const LOCAL_ATTACHMENT_PROTOCOL_VERSION: u16 = LOCAL_INPUT_CLIENT_PROTOCOL_VERSION;
pub(super) const LOCAL_PROCESSLESS_ATTACHMENT_PROTOCOL_VERSION: u16 = 2;
pub(super) const LOCAL_PROJECT_MOUNT_PROTOCOL_VERSION: u16 = 4;
pub(super) const LEGACY_LOCAL_ATTACHMENT_PROTOCOL_VERSION: u16 = 1;
pub(super) const SOCKET_FILE: &str = "namespace.ap.sock";
pub(super) const STATUS_FILE: &str = "host.json";
pub(super) const LOCK_FILE: &str = "host.lock";
const LEGACY_HOST_SUBDIR: &str = "Alan OS";
#[cfg(target_os = "macos")]
const PRODUCT_DIR: &str = "Alan";
const CANONICAL_RUN_DIR: &str = "run";

/// Filesystem paths for one local `alan9` Host endpoint (`namespace.ap.sock`, `host.json`, `host.lock`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEndpointPaths {
    pub root: PathBuf,
    pub socket: PathBuf,
    pub status: PathBuf,
    pub lock: PathBuf,
}

impl HostEndpointPaths {
    /// Resolve the canonical per-user `alan9` runtime directory:
    /// - macOS: `~/Library/Application Support/Alan/run/`
    /// - Linux: `$XDG_RUNTIME_DIR/alan/run/` (fallback: `$TMPDIR/alan-os-<uid>/run/`)
    pub fn canonical() -> Result<Self> {
        #[cfg(target_os = "macos")]
        let root = dirs::data_dir()
            .context("cannot determine platform application data directory")?
            .join(PRODUCT_DIR)
            .join(CANONICAL_RUN_DIR);

        #[cfg(not(target_os = "macos"))]
        let root = dirs::runtime_dir()
            .map(|dir| dir.join("alan").join(CANONICAL_RUN_DIR))
            .unwrap_or_else(|| {
                std::env::temp_dir()
                    .join(format!("alan-os-{}", current_uid()))
                    .join(CANONICAL_RUN_DIR)
            });

        Self::from_endpoint_dir(&root)
    }

    /// Detect the default local `alan9` Host endpoint (delegates to [`Self::canonical`]).
    pub fn detect() -> Result<Self> {
        Self::canonical()
    }

    /// Build endpoint paths directly inside `endpoint_dir` (`<endpoint_dir>/{namespace.ap.sock, host.json, host.lock}`).
    ///
    /// Used by [`Self::canonical`] and by tests that exercise canonical direct-root layout in a
    /// temporary directory without contending for the user's canonical socket.
    pub fn from_endpoint_dir(endpoint_dir: &Path) -> Result<Self> {
        validate_absolute_path("Host endpoint directory", endpoint_dir)?;
        Self::from_root_path(endpoint_dir.to_path_buf())
    }

    /// Build endpoint paths under an explicit isolated/ephemeral runtime directory
    /// (`<runtime_dir>/Alan OS/{namespace.ap.sock, host.json, host.lock}`).
    pub fn from_runtime_dir(runtime_dir: &Path) -> Result<Self> {
        validate_absolute_path("platform runtime directory", runtime_dir)?;
        Self::from_root_path(runtime_dir.join(LEGACY_HOST_SUBDIR))
    }

    /// Resolve an optional explicit runtime directory or fall back to [`Self::canonical`].
    ///
    /// When `explicit_runtime_dir` is `Some(dir)`, uses direct endpoint layout if `dir` directly
    /// holds canonical endpoint files (`host.json`, `namespace.ap.sock`, or `host.lock`) or equals
    /// the canonical root; otherwise uses `<dir>/Alan OS/`.
    pub fn resolve(explicit_runtime_dir: Option<&Path>) -> Result<Self> {
        let Some(dir) = explicit_runtime_dir else {
            return Self::canonical();
        };
        let is_canonical_root = Self::canonical()
            .map(|canonical| canonical.root == dir)
            .unwrap_or(false);
        let has_direct_files = dir.join(STATUS_FILE).exists()
            || dir.join(SOCKET_FILE).exists()
            || dir.join(LOCK_FILE).exists();
        if is_canonical_root || has_direct_files {
            Self::from_endpoint_dir(dir)
        } else {
            Self::from_runtime_dir(dir)
        }
    }

    fn from_root_path(root: PathBuf) -> Result<Self> {
        let paths = Self {
            socket: root.join(SOCKET_FILE),
            status: root.join(STATUS_FILE),
            lock: root.join(LOCK_FILE),
            root,
        };
        #[cfg(target_os = "macos")]
        ensure!(
            paths.socket.as_os_str().len() < 104,
            "Alan OS Host socket path exceeds the macOS limit: {}",
            paths.socket.display()
        );
        #[cfg(target_os = "linux")]
        ensure!(
            paths.socket.as_os_str().len() < 108,
            "Alan OS Host socket path exceeds the Linux limit: {}",
            paths.socket.display()
        );
        Ok(paths)
    }

    pub(crate) fn prepare_private_root(&self) -> Result<()> {
        if let Some(parent) = self.root.parent() {
            if !parent.exists() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create parent directory {}", parent.display()))?;
            }
            // Enforce private permissions on Alan-owned parent directories (such as
            // `<runtime_dir>` for `Alan OS` or `.../Alan` for `.../Alan/run`), without
            // attempting to chmod shared system roots like `/tmp` or `/var/folders/...`.
            let is_alan_subdir = self
                .root
                .file_name()
                .is_some_and(|name| name == LEGACY_HOST_SUBDIR);
            if is_alan_subdir {
                ensure_private_directory(parent)?;
            }
        }
        ensure_private_directory(&self.root)?;
        Ok(())
    }

    pub fn read_status(&self) -> Result<HostStatus> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.status)
            .with_context(|| format!("open Host status {}", self.status.display()))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.file_type().is_file(),
            "Host status path is not a file"
        );
        ensure!(
            metadata.uid() == current_uid(),
            "Host status has a foreign owner"
        );
        ensure!(metadata.mode() & 0o077 == 0, "Host status is not private");
        let status: HostStatus = serde_json::from_reader(file)?;
        status.validate_for(self)?;
        Ok(status)
    }

    /// Whether another Host currently holds the singleton lock, without creating it.
    pub fn has_active_host_lock(&self) -> Result<bool> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.lock)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("open Host singleton lock {}", self.lock.display()));
            }
        };
        verify_owned_private_file(&self.lock, false)?;
        // SAFETY: file owns a valid descriptor for the lifetime of the lock probe.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result == 0 {
            Ok(false)
        } else {
            let error = std::io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(libc::EWOULDBLOCK)) {
                Ok(true)
            } else {
                Err(error).context("probe Host singleton lock")
            }
        }
    }

    /// Probe whether a live, ready `alan9` Host currently owns this endpoint.
    ///
    /// Returns `Ok(Some(status))` only when `host.lock` is actively held, `host.json` is valid,
    /// owned by the current user, private (`0600`), reports `HostReadiness::Ready`, and names a
    /// live OS process. Returns `Ok(None)` when no live host is running or only stale files exist.
    pub fn probe_live_host(&self) -> Result<Option<HostStatus>> {
        if !self.has_active_host_lock()? {
            return Ok(None);
        }
        let status = match self.read_status() {
            Ok(status) => status,
            Err(_) => return Ok(None),
        };
        if status.readiness != HostReadiness::Ready || !process_alive(status.pid) {
            return Ok(None);
        }
        Ok(Some(status))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostReadiness {
    Ready,
    Stopping,
}

/// Who owns the lifetime of a running `alan9` Host instance.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostOwnerKind {
    /// Foreground CLI (`alan` or `alan host serve`) or legacy unspecified owner.
    #[default]
    Cli,
    /// `Alan.app` desktop companion owns this Host child process.
    DesktopApp,
    /// Explicit headless/background host service.
    Headless,
    /// Isolated ephemeral/test invocation (`--isolated` or custom runtime dir).
    Isolated,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostStatus {
    pub version: u16,
    #[serde(default = "legacy_local_attachment_protocol_version")]
    pub local_attachment_protocol_version: u16,
    pub boot_id: Uuid,
    pub pid: u32,
    #[serde(default)]
    pub owner_kind: HostOwnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_trust_posture: Option<String>,
    pub readiness: HostReadiness,
    pub socket: PathBuf,
}

impl HostStatus {
    /// Whether this Host supports processless local client attachments.
    pub fn supports_processless_attachment(&self) -> bool {
        self.local_attachment_protocol_version >= LOCAL_PROCESSLESS_ATTACHMENT_PROTOCOL_VERSION
    }

    /// Earlier Hosts reject unknown fields in versioned input.
    pub fn supports_input_client(&self) -> bool {
        self.local_attachment_protocol_version >= LOCAL_INPUT_CLIENT_PROTOCOL_VERSION
    }

    /// Whether the Host can mount a user-selected project in the Root Agent.
    pub fn supports_project_mount(&self) -> bool {
        self.local_attachment_protocol_version >= LOCAL_PROJECT_MOUNT_PROTOCOL_VERSION
    }

    /// Returns an actionable error when the Host needs an explicit restart.
    pub fn ensure_processless_attachment_supported(
        &self,
    ) -> std::result::Result<(), UnsupportedProcesslessAttachment> {
        if self.supports_processless_attachment() {
            Ok(())
        } else {
            Err(UnsupportedProcesslessAttachment {
                version: self.local_attachment_protocol_version,
            })
        }
    }

    pub(super) fn validate_for(&self, paths: &HostEndpointPaths) -> Result<()> {
        ensure!(
            self.version == STATUS_VERSION,
            "unsupported Host status version"
        );
        ensure!(self.pid > 0, "Host status pid must be positive");
        ensure!(self.socket == paths.socket, "Host status socket mismatch");
        Ok(())
    }
}

/// Typed error returned when another live Host already holds `host.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAlreadyRunning {
    pub lock_path: PathBuf,
}

impl std::fmt::Display for HostAlreadyRunning {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Alan OS Host is already running")
    }
}

impl std::error::Error for HostAlreadyRunning {}

/// Error returned when a running Host cannot accept a processless attachment.
#[derive(Debug)]
pub struct UnsupportedProcesslessAttachment {
    version: u16,
}

impl std::fmt::Display for UnsupportedProcesslessAttachment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Alan OS Host does not support processless attachment (local protocol {}); run `alan host stop` and retry",
            self.version
        )
    }
}

impl std::error::Error for UnsupportedProcesslessAttachment {}

fn legacy_local_attachment_protocol_version() -> u16 {
    LEGACY_LOCAL_ATTACHMENT_PROTOCOL_VERSION
}

pub(super) struct SingletonLock {
    file: File,
}

impl SingletonLock {
    pub(super) fn acquire(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .with_context(|| format!("open Host singleton lock {}", path.display()))?;
        verify_owned_private_file(path, false)?;
        // SAFETY: file owns a valid descriptor for the lifetime of the lock.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(libc::EWOULDBLOCK)) {
                return Err(HostAlreadyRunning {
                    lock_path: path.to_path_buf(),
                }
                .into());
            }
            return Err(error).context("acquire Host singleton lock");
        }
        Ok(Self { file })
    }
}

impl Drop for SingletonLock {
    fn drop(&mut self) {
        // SAFETY: the descriptor remains valid until file is dropped after this method.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

pub(super) fn write_status(path: &Path, status: &HostStatus) -> Result<()> {
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)?;
    serde_json::to_writer_pretty(&mut file, status)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)?;
    verify_owned_private_file(path, false)
}

pub(crate) fn remove_stale_owned_file(path: &Path) -> Result<()> {
    let Some(metadata) = std::fs::symlink_metadata(path).ok() else {
        return Ok(());
    };
    ensure!(
        !metadata.file_type().is_symlink(),
        "refusing to remove symlink {}",
        path.display()
    );
    ensure!(
        metadata.uid() == current_uid(),
        "refusing to remove foreign file {}",
        path.display()
    );
    std::fs::remove_file(path).with_context(|| format!("remove stale {}", path.display()))
}

fn ensure_private_directory(path: &Path) -> Result<()> {
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error).with_context(|| format!("create directory {}", path.display()));
        }
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open private directory {}", path.display()))?;
    let metadata = directory.metadata()?;
    ensure!(
        metadata.uid() == current_uid(),
        "directory has a foreign owner: {}",
        path.display()
    );
    directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

pub(crate) fn remove_owned_file(path: &Path) {
    if let Ok(metadata) = std::fs::symlink_metadata(path)
        && !metadata.file_type().is_symlink()
        && metadata.uid() == current_uid()
    {
        let _ = std::fs::remove_file(path);
    }
}

pub(super) fn verify_owned_private_file(path: &Path, socket: bool) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        !metadata.file_type().is_symlink(),
        "path is a symlink: {}",
        path.display()
    );
    if socket {
        ensure!(
            metadata.file_type().is_socket(),
            "path is not a socket: {}",
            path.display()
        );
    } else {
        ensure!(
            metadata.file_type().is_file(),
            "path is not a file: {}",
            path.display()
        );
    }
    ensure!(
        metadata.uid() == current_uid(),
        "path has a foreign owner: {}",
        path.display()
    );
    ensure!(
        metadata.mode() & 0o077 == 0,
        "path is not private: {}",
        path.display()
    );
    Ok(())
}

fn validate_absolute_path(label: &str, path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "{label} must be absolute: {}",
        path.display()
    );
    ensure!(
        !path
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir)),
        "{label} must not contain relative components: {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 performs only the existence/permission check.
    unsafe { libc::kill(pid, 0) == 0 }
}
