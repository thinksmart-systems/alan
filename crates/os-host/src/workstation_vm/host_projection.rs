//! Optional Host-side Two-Layer Secret Guard read-only projection for Local VM Workstations.
//!
//! Reuses `HostDirFs` + `HostDirPolicy` (PR #1531) and bridges the strictly read-only
//! filtered host tree into the VM over `aP`/`vsock` in the exact direction required by
//! each virtualization substrate (`HostListen` for Linux KVM `libkrun` `AF_VSOCK` port 9100;
//! `HostConnect` for macOS `apple/container --publish-socket`), while also projecting the
//! same `HostDirFs` into the Workstation's unified `AlanOsHost` `aP` namespace.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::tools::{PROTECTED_SUBPATHS, SandboxSpec};
use alan_ap::reference::MemFs;
use alan_ap::{FileServer, InProcessTransport, export_file_server};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::host_mounts::ensure_host_path_not_layer1_excluded;
use crate::local::endpoint::{current_uid, remove_owned_file, remove_stale_owned_file};
use crate::local::peer_uid;

/// Canonical mount point inside the Workstation namespace for the guarded read-only host projection.
pub const DEFAULT_HOST_PROJECTION_MOUNT: &str = "/mnt/workstation";

/// Transport direction used to connect the Host-side Secret Guard `aP` projection to the guest VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionBridgeMode {
    /// Host binds a private `0o600` `UnixListener` at `socket_path` and accepts same-UID connections
    /// (used by Linux KVM `libkrun` `krun_add_vsock_port(9100, host_sock)` and local socket tests).
    HostListen,
    /// Hypervisor (`apple/container --publish-socket <host_sock>:/run/alan/ap.sock`) creates the
    /// host proxy socket forwarding to a guest listener; Host connects out once the guest listener
    /// emits its first `aP` frame (ADR-0067 `cow_workspaces/guest.rs::connect_guest` direction).
    HostConnect,
}

/// Configuration for the optional strictly read-only Secret-Guard-filtered host projection.
///
/// There is intentionally no read-write variant: mutations back to Host repositories
/// flow exclusively through isolated CoW clones and explicit reviewed promotion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostProjectionConfig {
    /// Host directory to project read-only (e.g. `$HOME` or a narrower user subtree).
    pub host_root: PathBuf,
    /// Logical namespace path inside the Workstation (`DEFAULT_HOST_PROJECTION_MOUNT`).
    pub mount_point: String,
    /// Optional explicit Layer 1 read denylist override (defaults to `SandboxSpec::default_sensitive_read_denylist`).
    pub read_denylist_override: Option<Vec<PathBuf>>,
}

impl HostProjectionConfig {
    /// Create a default read-only host projection rooted at `host_root`, mounted at `/mnt/workstation`.
    pub fn read_only(host_root: impl Into<PathBuf>) -> Self {
        Self {
            host_root: host_root.into(),
            mount_point: DEFAULT_HOST_PROJECTION_MOUNT.to_string(),
            read_denylist_override: None,
        }
    }

    /// Override the Layer 1 structural denylist (used by hermetic tests with synthetic `$HOME`).
    pub fn with_denylist(mut self, denylist: Vec<PathBuf>) -> Self {
        self.read_denylist_override = Some(denylist);
        self
    }

    /// Override the logical mount point inside the Workstation namespace.
    pub fn with_mount_point(mut self, mount_point: impl Into<String>) -> Self {
        self.mount_point = mount_point.into();
        self
    }
}

/// Live Host-side read-only Secret-Guard-filtered projection serving both the VM `aP`/`vsock`
/// bridge and the Workstation's unified `AlanOsHost` namespace.
pub struct GuardedHostProjection {
    host_root: PathBuf,
    mount_point: String,
    mode: ProjectionBridgeMode,
    tree: Arc<HostDirFs>,
    read_denylist: Vec<PathBuf>,
    namespace: LiveNamespace,
    socket_path: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    server_task: Option<JoinHandle<()>>,
}

impl GuardedHostProjection {
    /// Validate `config` against Layer 1 structural exclusions, construct the strictly read-only
    /// `HostDirFs` + `HostDirPolicy`, expose an empty `/mnt/personal` directory mountpoint inside
    /// `/mnt` for the guest's VirtioFS bind-mount, and start the `aP` bridge in `mode` at `socket_path`.
    pub fn start(
        config: &HostProjectionConfig,
        socket_path: PathBuf,
        mode: ProjectionBridgeMode,
    ) -> Result<Self> {
        validate_mount_point(&config.mount_point)?;
        let denylist = config
            .read_denylist_override
            .clone()
            .unwrap_or_else(SandboxSpec::default_sensitive_read_denylist);

        // Fail closed before canonicalization or bind if the requested root (or its symlink
        // target) lies inside any Layer 1 exclusion (~/Library, ~/.ssh, Alan stores, etc.).
        ensure_host_path_not_layer1_excluded(&config.host_root, &denylist)?;
        let canonical_root = dunce::canonicalize(&config.host_root).with_context(|| {
            format!(
                "canonicalize workstation host projection root {}",
                config.host_root.display()
            )
        })?;
        ensure!(
            canonical_root.is_dir(),
            "workstation host projection root is not a directory: {}",
            canonical_root.display()
        );
        ensure_host_path_not_layer1_excluded(&canonical_root, &denylist)?;

        let policy = HostDirPolicy::for_host_mount(&canonical_root, &denylist, PROTECTED_SUBPATHS);
        let tree = Arc::new(
            HostDirFs::new(&canonical_root, HostDirAccess::ReadOnly)
                .map(|fs| fs.with_policy(policy))
                .map_err(|code| {
                    anyhow::anyhow!(
                        "export read-only guarded host projection for {}: {code:?}",
                        canonical_root.display()
                    )
                })?,
        );

        let namespace = LiveNamespace::new(Namespace::new());
        namespace.mount(
            &config.mount_point,
            InProcessTransport::new(tree.clone()),
            Access::ReadOnly,
        );
        // Reserve an empty `/mnt/personal` directory mountpoint inside the Guest FUSE `/mnt`
        // tree so controlled guest init can bind-mount full-POSIX VirtioFS `/personal` onto
        // `/mnt/personal` right after `alan-guest-mount` mounts `/mnt`.
        namespace.mount(
            "/mnt/personal",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files([]))),
            Access::ReadOnly,
        );
        // `alan-guest-mount` walks and stats both `/mnt` and `/agent/self` on startup before
        // spawning Guest FUSE workers (`crates/guest-mount/src/linux.rs`).
        namespace.mount(
            "/agent/self",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
                "placement",
                b"local_vm\n",
            ))),
            Access::ReadOnly,
        );

        remove_stale_owned_file(&socket_path)?;
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let server_task = match mode {
            ProjectionBridgeMode::HostListen => {
                let listener = UnixListener::bind(&socket_path).with_context(|| {
                    format!(
                        "bind workstation host projection aP socket {}",
                        socket_path.display()
                    )
                })?;
                std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
                spawn_host_listen_bridge(listener, namespace.clone(), shutdown_rx)
            }
            ProjectionBridgeMode::HostConnect => {
                // Leave `socket_path` unbound so `apple/container --publish-socket` binds the
                // host proxy socket cleanly, then connect out once the guest listener is ready.
                spawn_host_connect_bridge(socket_path.clone(), namespace.clone(), shutdown_rx)
            }
        };

        Ok(Self {
            host_root: canonical_root,
            mount_point: config.mount_point.clone(),
            mode,
            tree,
            read_denylist: denylist,
            namespace,
            socket_path,
            shutdown_tx,
            server_task: Some(server_task),
        })
    }

    /// Logical namespace path where this projection is mounted (e.g. `/mnt/workstation`).
    pub fn mount_point(&self) -> &str {
        &self.mount_point
    }

    /// Bridge direction used for this projection (`HostListen` or `HostConnect`).
    pub fn bridge_mode(&self) -> ProjectionBridgeMode {
        self.mode
    }

    /// Canonical Host root directory retained internally by the Host adapter.
    pub fn host_root(&self) -> &Path {
        &self.host_root
    }

    /// Private `aP` Unix socket path bridged into the VM over `vsock` / `--publish-socket`.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Read-only `FileServer` backed by the live Secret-Guard-enforced `HostDirFs`.
    pub fn file_server(&self) -> Arc<dyn FileServer> {
        self.tree.clone()
    }

    /// Underlying Secret-Guard-enforced `HostDirFs` for per-process Host Mount projection.
    pub(crate) fn host_dir_fs(&self) -> Arc<HostDirFs> {
        self.tree.clone()
    }

    /// Layer 1 / extra read denylist paths enforced for this Host projection.
    pub(crate) fn read_denylist(&self) -> &[PathBuf] {
        &self.read_denylist
    }

    /// Immediately revoke the underlying `HostDirFs` and shut down the VM projection bridge.
    ///
    /// Any open fids or retained connections immediately fail closed with `ErrorCode::NoAccess`.
    pub async fn revoke_and_stop(mut self) {
        self.tree.revoke();
        self.namespace.unmount("/mnt/personal");
        self.namespace.unmount(&self.mount_point);
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
        if self.mode == ProjectionBridgeMode::HostListen {
            remove_owned_file(&self.socket_path);
        }
    }
}

impl Drop for GuardedHostProjection {
    fn drop(&mut self) {
        self.tree.revoke();
        self.namespace.unmount("/mnt/personal");
        self.namespace.unmount(&self.mount_point);
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            task.abort();
        }
        if self.mode == ProjectionBridgeMode::HostListen {
            remove_owned_file(&self.socket_path);
        }
    }
}

fn spawn_host_listen_bridge(
    listener: UnixListener,
    serve_ns: LiveNamespace,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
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
                            tracing::warn!("rejected foreign-uid workstation projection connection");
                            continue;
                        }
                    }
                    let mount_fs = Arc::new(MountFs::from_live_namespace(serve_ns.clone()));
                    active.spawn(async move {
                        let (read, write) = stream.into_split();
                        let _ = export_file_server(mount_fs.clone(), BufReader::new(read), write).await;
                        mount_fs.clunk_all().await;
                    });
                }
                _ = active.join_next(), if !active.is_empty() => {}
            }
        }
        active.abort_all();
        while active.join_next().await.is_some() {}
    })
}

fn spawn_host_connect_bridge(
    socket_path: PathBuf,
    serve_ns: LiveNamespace,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        // Mirror ADR-0067 `cow_workspaces/guest.rs::connect_guest`: wait until the hypervisor
        // creates the proxy socket and the guest listener sends its first aP request byte.
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            let Ok(stream) = UnixStream::connect(&socket_path).await else {
                continue;
            };
            match peer_uid(&stream) {
                Ok(uid) if uid == current_uid() => {}
                _ => {
                    tracing::warn!("rejected foreign-uid workstation host-connect projection peer");
                    continue;
                }
            }
            let (read, write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let ready = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    false
                }
                buf = reader.fill_buf() => matches!(buf, Ok(bytes) if !bytes.is_empty()),
            };
            if !ready {
                continue;
            }
            let mount_fs = Arc::new(MountFs::from_live_namespace(serve_ns.clone()));
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        mount_fs.clunk_all().await;
                        break;
                    }
                }
                _ = export_file_server(mount_fs.clone(), reader, write) => {
                    mount_fs.clunk_all().await;
                }
            }
        }
    })
}

fn validate_mount_point(mount_point: &str) -> Result<()> {
    ensure!(
        mount_point.starts_with("/mnt/") && mount_point.len() > "/mnt/".len(),
        "workstation host projection mount point must be under `/mnt/` (got `{mount_point}`)"
    );
    ensure!(
        mount_point != "/mnt/personal" && !mount_point.starts_with("/mnt/personal/"),
        "workstation host projection mount point `{mount_point}` is reserved for VM personal storage"
    );
    for segment in mount_point.trim_start_matches('/').split('/') {
        ensure!(
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "invalid workstation host projection mount point `{mount_point}`"
        );
    }
    Ok(())
}
