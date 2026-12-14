//! Export an app-owned [`alan_ap::FileServer`] over a local Unix domain socket.

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_ap::{FileServer, export_file_server};
use anyhow::{Context, Result, ensure};
use tokio::io::BufReader;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

/// Running local Unix-socket `aP` server exporting an app-owned [`FileServer`].
///
/// Dropping or calling [`Self::shutdown`] stops accepting connections, aborts
/// active transport tasks, and removes the socket file.
pub struct ExportServerHandle {
    socket_path: PathBuf,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl ExportServerHandle {
    /// Absolute path to the bound Unix domain socket.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Gracefully stop the Unix socket listener and remove the socket file.
    pub async fn shutdown(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        remove_socket_best_effort(&self.socket_path);
        Ok(())
    }
}

impl Drop for ExportServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        remove_socket_best_effort(&self.socket_path);
    }
}

/// Bind a private (`0o600`) local Unix domain socket at `socket_path` and serve
/// `server` over raw framed `aP` to same-UID peers.
pub async fn serve_fileserver_unix(
    socket_path: impl AsRef<Path>,
    server: Arc<dyn FileServer>,
) -> Result<ExportServerHandle> {
    let socket_path = socket_path.as_ref().to_path_buf();
    ensure!(
        socket_path.is_absolute(),
        "exported FileServer socket path must be absolute: {}",
        socket_path.display()
    );
    validate_socket_path_len(&socket_path)?;

    if let Some(parent) = socket_path.parent() {
        ensure_private_directory(parent)?;
    }
    remove_stale_owned_socket(&socket_path)?;

    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("bind app FileServer socket {}", socket_path.display()))?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("chmod 0600 on {}", socket_path.display()))?;

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task_path = socket_path.clone();
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    let (stream, _) = match accepted {
                        Ok(pair) => pair,
                        Err(error) => {
                            tracing::warn!(%error, path = %task_path.display(), "accept on app FileServer socket failed");
                            continue;
                        }
                    };
                    match verify_same_uid(&stream) {
                        Ok(()) => {}
                        Err(error) => {
                            tracing::warn!(%error, path = %task_path.display(), "rejected app FileServer connection from foreign UID");
                            continue;
                        }
                    }
                    let server = server.clone();
                    connections.spawn(async move {
                        let (read, write) = stream.into_split();
                        if let Err(error) = export_file_server(server, BufReader::new(read), write).await {
                            tracing::debug!(%error, "app FileServer aP connection ended");
                        }
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    });

    Ok(ExportServerHandle {
        socket_path,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

pub(crate) fn current_uid() -> u32 {
    // SAFETY: `geteuid` is a thread-safe POSIX syscall taking no pointers.
    unsafe { libc::geteuid() }
}

pub(crate) fn verify_same_uid(stream: &UnixStream) -> Result<()> {
    let cred = stream
        .peer_cred()
        .context("read peer credentials on Unix socket")?;
    let expected = current_uid();
    ensure!(
        cred.uid() == expected,
        "Unix socket peer UID {} does not match current UID {}",
        cred.uid(),
        expected
    );
    Ok(())
}

pub(crate) fn validate_socket_path_len(socket_path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    ensure!(
        socket_path.as_os_str().len() < 104,
        "Unix socket path exceeds macOS 103-byte limit: {}",
        socket_path.display()
    );
    #[cfg(target_os = "linux")]
    ensure!(
        socket_path.as_os_str().len() < 108,
        "Unix socket path exceeds Linux 107-byte limit: {}",
        socket_path.display()
    );
    Ok(())
}

fn ensure_private_directory(dir: &Path) -> Result<()> {
    if !dir.exists() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create socket directory {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 on {}", dir.display()))?;
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(dir)
        .with_context(|| format!("inspect socket directory {}", dir.display()))?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "socket parent path is not a real directory: {}",
        dir.display()
    );
    Ok(())
}

fn remove_stale_owned_socket(path: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| format!("inspect existing path {}", path.display()));
        }
    };
    ensure!(
        meta.file_type().is_socket(),
        "refusing to overwrite non-socket path {}",
        path.display()
    );
    ensure!(
        meta.uid() == current_uid(),
        "refusing to remove foreign-owned socket {}",
        path.display()
    );
    std::fs::remove_file(path)
        .with_context(|| format!("remove stale socket {}", path.display()))?;
    Ok(())
}

fn remove_socket_best_effort(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_socket()
        && meta.uid() == current_uid()
    {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ap_client::ApClient;
    use alan_ap::ImportedFileServer;
    use alan_ap::reference::MemFs;

    #[tokio::test]
    async fn serve_fileserver_unix_serves_ap_and_cleans_up_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("app.ap.sock");
        let fs = Arc::new(MemFs::writable());
        let handle = serve_fileserver_unix(&sock_path, fs).await.unwrap();
        assert!(sock_path.exists());
        let mode = std::fs::symlink_metadata(&sock_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let stream = UnixStream::connect(&sock_path).await.unwrap();
        let (read, write) = stream.into_split();
        let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
        let client = ApClient::new(imported);

        client
            .create_and_write("/hello.txt", b"plan9")
            .await
            .unwrap();
        let data = client.read_file("/hello.txt").await.unwrap();
        assert_eq!(data, b"plan9");

        drop(client);
        handle.shutdown().await.unwrap();
        assert!(!sock_path.exists());
    }
}
