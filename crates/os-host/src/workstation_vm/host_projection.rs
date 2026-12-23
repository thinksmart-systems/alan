//! Optional Host-side Two-Layer Secret Guard read-only projection for Local VM Workstations.
//!
//! Reuses `HostDirFs` + `HostDirPolicy` (PR #1531) and serves the strictly read-only
//! filtered host tree over a private `aP` Unix socket (bridged into the VM via
//! `apple/container --publish-socket` or Linux KVM `AF_VSOCK`) as well as into the
//! Workstation's unified `aP` namespace at `/mnt/workstation`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{PROTECTED_SUBPATHS, SandboxSpec};
use alan_ap::{InProcessTransport, export_file_server};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use anyhow::{Context, Result, ensure};
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::host_mounts::ensure_host_path_not_layer1_excluded;
use crate::local::endpoint::{current_uid, remove_owned_file, remove_stale_owned_file};
use crate::local::peer_uid;

/// Canonical mount point inside the Workstation namespace for the guarded read-only host projection.
pub const DEFAULT_HOST_PROJECTION_MOUNT: &str = "/mnt/workstation";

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
/// bridge socket and the Workstation's unified `aP` namespace.
pub struct GuardedHostProjection {
    host_root: PathBuf,
    mount_point: String,
    tree: Arc<HostDirFs>,
    namespace: LiveNamespace,
    socket_path: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    server_task: Option<JoinHandle<()>>,
}

impl GuardedHostProjection {
    /// Validate `config` against Layer 1 structural exclusions, construct the strictly read-only
    /// `HostDirFs` + `HostDirPolicy`, and bind a private `0o600` `aP` Unix socket at `socket_path`.
    pub fn start(config: &HostProjectionConfig, socket_path: PathBuf) -> Result<Self> {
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

        remove_stale_owned_file(&socket_path)?;
        let listener = UnixListener::bind(&socket_path).with_context(|| {
            format!(
                "bind workstation host projection aP socket {}",
                socket_path.display()
            )
        })?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let serve_ns = namespace.clone();
        let server_task = tokio::spawn(async move {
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
        });

        Ok(Self {
            host_root: canonical_root,
            mount_point: config.mount_point.clone(),
            tree,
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

    /// Canonical Host root directory retained internally by the Host adapter.
    pub fn host_root(&self) -> &Path {
        &self.host_root
    }

    /// Private `0o600` `aP` Unix socket path bridged into the VM over `vsock`/`--publish-socket`.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Read-only `aP` transport backed by the live Secret-Guard-enforced `HostDirFs`.
    pub fn file_tree(&self) -> InProcessTransport {
        InProcessTransport::new(self.tree.clone())
    }

    /// Immediately revoke the underlying `HostDirFs` and shut down the VM projection socket.
    ///
    /// Any open fids or retained connections immediately fail closed with `ErrorCode::NoAccess`.
    pub async fn revoke_and_stop(mut self) {
        self.tree.revoke();
        self.namespace.unmount(&self.mount_point);
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
        remove_owned_file(&self.socket_path);
    }
}

impl Drop for GuardedHostProjection {
    fn drop(&mut self) {
        self.tree.revoke();
        self.namespace.unmount(&self.mount_point);
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.server_task.take() {
            task.abort();
        }
        remove_owned_file(&self.socket_path);
    }
}

fn validate_mount_point(mount_point: &str) -> Result<()> {
    ensure!(
        mount_point.starts_with("/mnt/") && mount_point.len() > "/mnt/".len(),
        "workstation host projection mount point must be under `/mnt/` (got `{mount_point}`)"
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
