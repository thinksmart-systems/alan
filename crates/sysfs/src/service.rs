//! Multi-socket `aP` Unix-socket exporter (`AlanSysCompositorService`) shared by both
//! `alan-sys-compositor` (`niri` Step 2) and native Smithay `alan-comp` (Steps 3–4).

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::export_file_server;
use anyhow::{Context, Result};
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::compositor::{CompositorDomainServers, SysCompositorBackend};
use crate::{SysDomain, SysMountPolicy};

/// Live Unix-socket `aP` service exporting all 5 compositor domains (`sys-win.sock`,
/// `sys-security.sock`, `sys-input.sock`, `sys-clipboard.sock`, `sys-display.sock`).
///
/// Enforces `0700` socket directory and `0600` socket file permissions, allocates a dedicated
/// [`crate::SysDomainFs`] per connected client so concurrent `aP` sessions never collide on fid
/// namespaces, and tracks all active client connections in a [`JoinSet`] so [`Self::shutdown`]
/// cancels and drains active clients cleanly.
pub struct AlanSysCompositorService {
    socket_dir: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    accept_tasks: Vec<JoinHandle<()>>,
}

impl AlanSysCompositorService {
    /// Bind all 5 compositor-domain `aP` Unix sockets (`0600`) inside `socket_dir` (`0700`).
    pub fn bind<B: SysCompositorBackend + 'static>(
        socket_dir: PathBuf,
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Result<Self> {
        if let Ok(meta) = std::fs::symlink_metadata(&socket_dir) {
            anyhow::ensure!(
                meta.file_type().is_dir(),
                "refusing to bind sysfs sockets in non-directory {}",
                socket_dir.display()
            );
        } else {
            std::fs::create_dir_all(&socket_dir)
                .with_context(|| format!("create sysfs socket dir {}", socket_dir.display()))?;
        }
        std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", socket_dir.display()))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut accept_tasks = Vec::with_capacity(SysDomain::COMPOSITOR_DOMAINS.len());

        for domain in SysDomain::COMPOSITOR_DOMAINS {
            let sock_path = socket_dir.join(domain.socket_filename());
            if let Ok(meta) = std::fs::symlink_metadata(&sock_path) {
                anyhow::ensure!(
                    meta.file_type().is_socket(),
                    "refusing to replace non-socket path {}",
                    sock_path.display()
                );
                std::fs::remove_file(&sock_path)?;
            }
            let listener = UnixListener::bind(&sock_path)
                .with_context(|| format!("bind {}", sock_path.display()))?;
            std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", sock_path.display()))?;
            let mut rx = shutdown_rx.clone();
            let domain_backend = Arc::clone(&backend);
            let task = tokio::spawn(async move {
                let mut client_tasks: JoinSet<()> = JoinSet::new();
                loop {
                    tokio::select! {
                        biased;
                        changed = rx.changed() => {
                            if changed.is_err() || *rx.borrow() {
                                break;
                            }
                        }
                        Some(_) = client_tasks.join_next(), if !client_tasks.is_empty() => {}
                        accepted = listener.accept() => {
                            let (stream, _) = match accepted {
                                Ok(conn) => conn,
                                Err(err) => {
                                    tracing::warn!(
                                        %err,
                                        domain = domain.as_str(),
                                        "sysfs compositor socket accept failed"
                                    );
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                    continue;
                                }
                            };
                            // Dedicated `SysDomainFs` per Unix client so concurrent sessions
                            // never collide on `aP` fid namespaces while sharing one backend.
                            let Some(srv) = CompositorDomainServers::server_for_domain(
                                domain,
                                Arc::clone(&domain_backend),
                                policy,
                            ) else {
                                continue;
                            };
                            let mut client_rx = rx.clone();
                            client_tasks.spawn(async move {
                                let (read_half, write_half) = stream.into_split();
                                let serve =
                                    export_file_server(srv, BufReader::new(read_half), write_half);
                                tokio::select! {
                                    biased;
                                    _ = async {
                                        while !*client_rx.borrow() {
                                            if client_rx.changed().await.is_err() {
                                                break;
                                            }
                                        }
                                    } => {}
                                    _ = serve => {}
                                }
                            });
                        }
                    }
                }
                client_tasks.abort_all();
                while client_tasks.join_next().await.is_some() {}
            });
            accept_tasks.push(task);
        }

        Ok(Self {
            socket_dir,
            shutdown_tx,
            accept_tasks,
        })
    }

    /// Return the bound Unix socket path for `domain`.
    pub fn socket_path(&self, domain: SysDomain) -> PathBuf {
        self.socket_dir.join(domain.socket_filename())
    }

    /// Gracefully stop all socket acceptors, cancel/drain active clients, and remove exported sockets.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.accept_tasks.drain(..) {
            let _ = task.await;
        }
        self.cleanup_sockets();
    }

    fn cleanup_sockets(&self) {
        for domain in SysDomain::COMPOSITOR_DOMAINS {
            let path = self.socket_path(domain);
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_socket()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

impl Drop for AlanSysCompositorService {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in &self.accept_tasks {
            task.abort();
        }
        self.cleanup_sockets();
    }
}
