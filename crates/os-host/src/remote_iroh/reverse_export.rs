//! Explicit, revocable reverse export (`/mnt/term/<name>`) over `alan/ap/1`
//! (ADR-0028 D12 & ADR-0072 M4).
//!
//! On the same authenticated Iroh QUIC connection as a remote lease attachment,
//! a client may open a bidirectional stream with header:
//! `export <lease_id> <name> <read-only|read-write>\n`
//!
//! The client serves a bounded local [`FileServer`] (for example, [`HostDirFs`]
//! with explicit `ReadOnly` or `ReadWrite` access) while the remote host wraps
//! the stream in [`ImportedFileServer`] and mounts it strictly inside that
//! lease's private namespace at `/mnt/term/<name>`.

use std::path::Path;
use std::sync::Arc;

use alan_ap::{FileServer, ImportedFileServer, InProcessTransport, export_file_server};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_service_manager::{
    REVERSE_EXPORT_MOUNT_PREFIX, RemoteAccessService, RemotePeerProvenance, ReverseExportAccess,
    validate_export_name,
};
use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::read_stream_header;
use super::transport::RemoteAttachedNamespace;

/// Client-side handle to an active `/mnt/term/<name>` reverse export stream.
///
/// Closing or dropping this handle immediately closes the underlying QUIC
/// reverse-export stream, causing the remote host to unmount `/mnt/term/<name>`.
pub struct ReverseExportHandle {
    /// Export mount segment `<name>`.
    pub name: String,
    /// Full remote mount path (`/mnt/term/<name>`).
    pub mount_path: String,
    /// Requested read-only or read-write access mode.
    pub access: ReverseExportAccess,
    stop_tx: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
}

impl ReverseExportHandle {
    /// Explicitly close the reverse-export stream and wait for the client export task to stop.
    pub async fn close(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for ReverseExportHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl RemoteAttachedNamespace {
    /// Open an explicit, revocable reverse-export stream on this authenticated
    /// `alan/ap/1` connection, projecting `server` at `/mnt/term/<name>` inside
    /// the remote lease's private namespace.
    pub async fn export_file_server(
        &self,
        name: &str,
        server: Arc<dyn FileServer>,
        access: ReverseExportAccess,
    ) -> Result<ReverseExportHandle> {
        let clean_name = validate_export_name(name)
            .map_err(|_| anyhow::anyhow!("invalid reverse-export mount name `{name}`"))?;
        let mount_path = format!("{REVERSE_EXPORT_MOUNT_PREFIX}/{clean_name}");

        let (mut send, recv) = self
            .connection()
            .open_bi()
            .await
            .context("open reverse-export stream on alan/ap/1")?;
        let header = format!(
            "export {} {} {}\n",
            self.lease_id,
            clean_name,
            access.as_wire_token()
        );
        send.write_all(header.as_bytes())
            .await
            .context("write reverse-export header")?;
        send.flush().await.context("flush reverse-export header")?;

        let mut reader = BufReader::new(recv);
        let status_line = read_stream_header(&mut reader).await?;
        ensure!(
            status_line == "ok",
            "remote reverse export `{clean_name}` rejected: {status_line}"
        );

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let export_fut = export_file_server(server, reader, send);
            tokio::pin!(export_fut);
            tokio::select! {
                _ = stop_rx.changed() => {}
                _ = &mut export_fut => {}
            }
        });

        Ok(ReverseExportHandle {
            name: clean_name,
            mount_path,
            access,
            stop_tx: Some(stop_tx),
            task: Some(task),
        })
    }

    /// Explicitly export a bounded local host directory into the remote lease's
    /// namespace at `/mnt/term/<name>` via [`HostDirFs`].
    pub async fn export_dir(
        &self,
        name: &str,
        local_dir: &Path,
        access: ReverseExportAccess,
    ) -> Result<ReverseExportHandle> {
        ensure!(
            local_dir.is_dir(),
            "reverse-export path `{}` is not an existing directory",
            local_dir.display()
        );
        let dir_access = match access {
            ReverseExportAccess::ReadOnly => HostDirAccess::ReadOnly,
            ReverseExportAccess::ReadWrite => HostDirAccess::ReadWrite,
        };
        let fs = HostDirFs::new(local_dir, dir_access).with_context(|| {
            format!(
                "initialize bounded HostDirFs for reverse export `{}` ({})",
                name,
                local_dir.display()
            )
        })?;
        self.export_file_server(name, Arc::new(fs), access).await
    }
}

/// Server-side handler for `export <lease_id> <name> <read-only|read-write>\n`
/// streams arriving on `alan/ap/1`.
pub(super) async fn handle_reverse_export_stream(
    service: Arc<RemoteAccessService>,
    provenance: RemotePeerProvenance,
    args: &str,
    reader: BufReader<iroh::endpoint::RecvStream>,
    mut send: iroh::endpoint::SendStream,
) -> Result<()> {
    let mut parts = args.split_whitespace();
    let (Some(lease_id), Some(name), Some(access_token), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        let _ = send.write_all(b"err invalid_export_header\n").await;
        let _ = send.finish();
        return Ok(());
    };

    let access = match ReverseExportAccess::parse_wire_token(access_token) {
        Ok(access) => access,
        Err(_) => {
            let _ = send.write_all(b"err invalid_access_mode\n").await;
            let _ = send.finish();
            return Ok(());
        }
    };

    let clean_name = match service
        .validate_reverse_export_target(&provenance, lease_id, name)
        .await
    {
        Ok(clean) => clean,
        Err(code) => {
            let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
            let _ = send.finish();
            return Ok(());
        }
    };

    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let transport = InProcessTransport::new(Arc::clone(&imported) as Arc<dyn FileServer>);
    // Hold the writer lock across mount installation so `"ok\n"` (or `"err ..."`) is
    // strictly ordered before any `aP` request frames AND the mount is guaranteed live
    // before the client observes success.
    let mut writer_guard = imported.lock_writer().await;
    let mut mount = match service
        .mount_reverse_export(&provenance, lease_id, &clean_name, access, transport)
        .await
    {
        Ok(mount) => mount,
        Err(code) => {
            if let Some(send) = writer_guard.as_mut() {
                let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
                let _ = send.finish();
            }
            drop(writer_guard);
            imported.close().await;
            return Ok(());
        }
    };

    let ack_result: Result<()> = match writer_guard.as_mut() {
        Some(send) => match send.write_all(b"ok\n").await {
            Ok(()) => send.flush().await.map_err(anyhow::Error::from),
            Err(error) => Err(error.into()),
        },
        None => Err(anyhow::anyhow!(
            "reverse-export writer closed before acknowledgement"
        )),
    };
    drop(writer_guard);
    if let Err(error) = ack_result {
        imported.close().await;
        service
            .unmount_reverse_export(&mount.lease_id, &mount.name, Some(mount.mount_gen))
            .await;
        return Err(error);
    }

    tokio::select! {
        biased;
        () = mount.revoked.cancelled() => {}
        () = imported.closed() => {}
    }

    imported.close().await;
    service
        .unmount_reverse_export(&mount.lease_id, &mount.name, Some(mount.mount_gen))
        .await;
    Ok(())
}
