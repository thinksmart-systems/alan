//! Export an app-owned [`alan_ap::FileServer`] over a local Unix domain socket.

use std::collections::HashMap;
use std::future::Future;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, export_file_server,
};
use anyhow::{Context, Result, ensure};
use tokio::io::BufReader;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

/// Running local Unix-socket `aP` server exporting an app-owned [`FileServer`].
///
/// Dropping or calling [`Self::shutdown`] stops accepting connections, aborts
/// active transport tasks, and removes the socket file bound by this handle.
pub struct ExportServerHandle {
    socket_path: PathBuf,
    socket_identity: (u64, u64),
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
        remove_socket_best_effort(&self.socket_path, self.socket_identity);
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
        remove_socket_best_effort(&self.socket_path, self.socket_identity);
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
    let bound_meta = std::fs::symlink_metadata(&socket_path)
        .with_context(|| format!("inspect bound socket {}", socket_path.display()))?;
    let socket_identity = (bound_meta.dev(), bound_meta.ino());

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let task_path = socket_path.clone();
    let next_server_fid = Arc::new(AtomicU64::new(1));
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        let active_scopes: Arc<Mutex<HashMap<u64, Arc<ConnectionScopedFileServer>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut next_conn_id: u64 = 1;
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
                    let conn_id = next_conn_id;
                    next_conn_id = next_conn_id.wrapping_add(1);
                    let scoped = Arc::new(ConnectionScopedFileServer::new(
                        server.clone(),
                        next_server_fid.clone(),
                    ));
                    active_scopes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(conn_id, scoped.clone());
                    let scopes_cleanup = active_scopes.clone();
                    connections.spawn(async move {
                        let (read, write) = stream.into_split();
                        if let Err(error) = export_file_server(scoped.clone(), BufReader::new(read), write).await {
                            tracing::debug!(%error, "app FileServer aP connection ended");
                        }
                        scoped.clunk_all().await;
                        scopes_cleanup
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&conn_id);
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
        connections.abort_all();
        while connections.join_next().await.is_some() {}
        let remaining_scopes: Vec<Arc<ConnectionScopedFileServer>> = active_scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, scope)| scope)
            .collect();
        for scope in remaining_scopes {
            scope.clunk_all().await;
        }
    });

    Ok(ExportServerHandle {
        socket_path,
        socket_identity,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

#[allow(
    unsafe_code,
    reason = "POSIX geteuid for same-UID Unix socket peer check"
)]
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
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => anyhow::bail!(
            "refusing to replace live Unix socket endpoint {}",
            path.display()
        ),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!("probe existing Unix socket liveness at {}", path.display())
            });
        }
    }
    std::fs::remove_file(path)
        .with_context(|| format!("remove stale socket {}", path.display()))?;
    Ok(())
}

fn remove_socket_best_effort(path: &Path, expected_identity: (u64, u64)) {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_socket()
        && meta.uid() == current_uid()
        && (meta.dev(), meta.ino()) == expected_identity
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Per-connection FID translator isolating concurrent clients sharing one [`FileServer`]
/// and clunking any leaked FIDs when a client disconnects.
struct ConnectionScopedFileServer {
    inner: Arc<dyn FileServer>,
    next_server_fid: Arc<AtomicU64>,
    fids: Mutex<HashMap<Fid, Fid>>,
}

impl ConnectionScopedFileServer {
    fn new(inner: Arc<dyn FileServer>, next_server_fid: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            next_server_fid,
            fids: Mutex::new(HashMap::new()),
        }
    }

    fn alloc_server_fid(&self) -> Fid {
        let raw = self.next_server_fid.fetch_add(1, Ordering::Relaxed);
        if raw == 0 {
            Fid::new(self.next_server_fid.fetch_add(1, Ordering::Relaxed))
        } else {
            Fid::new(raw)
        }
    }

    fn resolve_existing(&self, client_fid: Fid) -> Result<Fid, ErrorCode> {
        if client_fid == Fid::ROOT {
            return Ok(Fid::ROOT);
        }
        self.fids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&client_fid)
            .copied()
            .ok_or(ErrorCode::BadRequest)
    }

    fn reserve_new(&self, new_client_fid: Fid) -> Result<Fid, ErrorCode> {
        if new_client_fid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        let mut table = self.fids.lock().unwrap_or_else(|e| e.into_inner());
        if table.contains_key(&new_client_fid) {
            return Err(ErrorCode::BadRequest);
        }
        let server_fid = self.alloc_server_fid();
        table.insert(new_client_fid, server_fid);
        Ok(server_fid)
    }

    fn rollback_new(&self, new_client_fid: Fid) {
        self.fids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&new_client_fid);
    }

    fn take_existing(&self, client_fid: Fid) -> Result<Fid, ErrorCode> {
        if client_fid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        self.fids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&client_fid)
            .ok_or(ErrorCode::BadRequest)
    }

    async fn clunk_all(&self) {
        let remaining: Vec<Fid> = {
            let mut table = self.fids.lock().unwrap_or_else(|e| e.into_inner());
            table.drain().map(|(_, server_fid)| server_fid).collect()
        };
        for server_fid in remaining {
            let _ = self.inner.clunk(server_fid).await;
        }
    }
}

impl FileServer for ConnectionScopedFileServer {
    fn walk<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        newfid: Fid,
        names: &'life1 [String],
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Qid, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let names = names.to_vec();
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            let new_server_fid = self.reserve_new(newfid)?;
            match self.inner.walk(server_fid, new_server_fid, &names).await {
                Ok(qid) => Ok(qid),
                Err(err) => {
                    self.rollback_new(newfid);
                    Err(err)
                }
            }
        })
    }

    fn open<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
        mode: OpenMode,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Qid, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            self.inner.open(server_fid, mode).await
        })
    }

    fn read<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
        offset: Offset,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Vec<u8>, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            self.inner.read(server_fid, offset, count).await
        })
    }

    fn write<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        offset: Offset,
        data: &'life1 [u8],
    ) -> Pin<Box<dyn Future<Output = std::result::Result<u32, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let data = data.to_vec();
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            self.inner.write(server_fid, offset, &data).await
        })
    }

    fn stat<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Stat, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            self.inner.stat(server_fid).await
        })
    }

    fn create<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        newfid: Fid,
        name: &'life1 str,
        kind: FileKind,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Qid, ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let name = name.to_string();
        Box::pin(async move {
            let server_fid = self.resolve_existing(fid)?;
            let new_server_fid = self.reserve_new(newfid)?;
            match self
                .inner
                .create(server_fid, new_server_fid, &name, kind)
                .await
            {
                Ok(qid) => Ok(qid),
                Err(err) => {
                    self.rollback_new(newfid);
                    Err(err)
                }
            }
        })
    }

    fn remove<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            if fid == Fid::ROOT {
                return Err(ErrorCode::BadRequest);
            }
            let server_fid = self.resolve_existing(fid)?;
            self.inner.remove(server_fid).await?;
            let _ = self.take_existing(fid);
            Ok(())
        })
    }

    fn clunk<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), ErrorCode>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let server_fid = self.take_existing(fid)?;
            self.inner.clunk(server_fid).await
        })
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

    #[tokio::test]
    async fn serve_fileserver_unix_isolates_fids_across_concurrent_and_reconnecting_clients() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("multi.ap.sock");
        let fs = Arc::new(MemFs::writable());
        let handle = serve_fileserver_unix(&sock_path, fs).await.unwrap();

        let connect = || async {
            let stream = UnixStream::connect(&sock_path).await.unwrap();
            let (read, write) = stream.into_split();
            let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
            ApClient::new(imported)
        };

        let c1 = connect().await;
        c1.create_and_write("/shared.txt", b"v1").await.unwrap();

        // Hold an open fid (Fid::new(1) on c1's server-local numbering) while c2 connects
        // and also allocates Fid::new(1) on its own connection.
        let tail1 = c1.tail("/shared.txt").await.unwrap();
        let c2 = connect().await;
        assert_eq!(c2.read_file("/shared.txt").await.unwrap(), b"v1");

        // Drop c1 without explicitly clunking tail1; a reconnecting client must still work cleanly.
        drop(tail1);
        drop(c1);
        drop(c2);

        let c3 = connect().await;
        assert_eq!(c3.read_file("/shared.txt").await.unwrap(), b"v1");
        drop(c3);
        handle.shutdown().await.unwrap();
    }
}
