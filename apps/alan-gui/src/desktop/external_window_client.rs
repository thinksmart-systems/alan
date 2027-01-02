//! Unix async `SurfaceBridgeStream` client, reconnect loop, and `/mnt/sys/win` `aP` helpers.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use alan_ap::surface_bridge::{
    CompositorToShellMessage, SURFACE_BRIDGE_PROTOCOL_VERSION, ShellToCompositorMessage,
    SurfaceBridgeError, SurfaceBridgeStream,
};
use tokio::sync::{mpsc, watch};

use super::{
    ExternalWindowHub, OUTBOUND_QUEUE_CAPACITY, SYS_WIN_SOCKET_NAME, SysWinMeta, hub,
    resolve_surface_bridge_socket_path,
};

/// Async client managing a single `SurfaceBridgeStream` session and auto-reconnect loop.
pub(crate) struct ExternalWindowClient;

impl ExternalWindowClient {
    /// Connect once to `bridge_path`, complete the `Hello` / `HelloAck` handshake, and pump
    /// inbound compositor frames + outbound Shell commands until disconnect or shutdown.
    pub(crate) async fn connect_and_run_once(
        bridge_path: &Path,
        hub: Arc<ExternalWindowHub>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), SurfaceBridgeError> {
        let stream = SurfaceBridgeStream::connect(bridge_path).await?;
        let hello = ShellToCompositorMessage::Hello {
            protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
            shell_name: "alan-gui".to_string(),
        };
        stream.send_shell_message(&hello).await?;

        let (ack, ack_fds) = stream.recv_compositor_message().await?;
        if !ack_fds.is_empty() {
            return Err(SurfaceBridgeError::FdCountMismatch {
                expected: 0,
                actual: ack_fds.len(),
            });
        }
        let compositor = match ack {
            CompositorToShellMessage::HelloAck {
                protocol_version,
                compositor,
            } => {
                if protocol_version != SURFACE_BRIDGE_PROTOCOL_VERSION {
                    return Err(SurfaceBridgeError::UnsupportedProtocolVersion {
                        expected: SURFACE_BRIDGE_PROTOCOL_VERSION,
                        actual: protocol_version,
                    });
                }
                compositor
            }
            other => {
                return Err(SurfaceBridgeError::InvalidMessage(format!(
                    "expected hello_ack from compositor, got {other:?}"
                )));
            }
        };

        let (outbound_tx, mut outbound_rx) =
            mpsc::channel::<ShellToCompositorMessage>(OUTBOUND_QUEUE_CAPACITY);
        hub.set_connected(
            compositor,
            bridge_path.parent().map(Path::to_path_buf),
            outbound_tx,
        );

        // Run inbound receive and outbound send as two independent full-duplex loops sharing
        // `Arc<SurfaceBridgeStream>` so outbound commands never cancel an in-flight mid-frame
        // `recv_compositor_message()` (which would poison the receive direction fail-closed).
        let stream = Arc::new(stream);
        let inbound_stream = Arc::clone(&stream);
        let inbound_hub = Arc::clone(&hub);
        let inbound_bridge_path = bridge_path.to_path_buf();
        let inbound_loop = async move {
            loop {
                match inbound_stream.recv_compositor_message().await {
                    Ok((msg, fds)) => {
                        let new_wid = match &msg {
                            CompositorToShellMessage::FrameReady(desc)
                                if inbound_hub.window_entry(&desc.window_id).is_none() =>
                            {
                                Some(desc.window_id.clone())
                            }
                            _ => None,
                        };
                        inbound_hub.handle_compositor_message(msg, fds);
                        if let Some(wid) = new_wid
                            && let Some(win_sock) = inbound_bridge_path
                                .parent()
                                .map(|dir| dir.join(SYS_WIN_SOCKET_NAME))
                                .filter(|p| p.exists())
                        {
                            let hub_clone = Arc::clone(&inbound_hub);
                            tokio::spawn(async move {
                                if let Some(meta) = fetch_sys_win_meta(&win_sock, &wid).await {
                                    hub_clone.apply_window_metadata(&[meta]);
                                }
                            });
                        }
                    }
                    Err(SurfaceBridgeError::Closed) => return Ok(()),
                    Err(err) => return Err(err),
                }
            }
        };

        let outbound_stream = Arc::clone(&stream);
        let outbound_hub = Arc::clone(&hub);
        let release_notify = outbound_hub.release_notify_handle();
        let outbound_loop = async move {
            loop {
                while let Some((window_id, seq)) = outbound_hub.take_pending_release() {
                    outbound_stream
                        .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                            window_id,
                            seq,
                        })
                        .await?;
                }
                let notified = release_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if outbound_hub.has_pending_release() {
                    continue;
                }
                tokio::select! {
                    biased;
                    () = &mut notified => continue,
                    maybe_msg = outbound_rx.recv() => match maybe_msg {
                        Some(msg) => outbound_stream.send_shell_message(&msg).await?,
                        None => return Ok(()),
                    },
                }
            }
        };

        let shutdown_wait = async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        };

        let result = tokio::select! {
            biased;
            () = shutdown_wait => Ok(()),
            res = inbound_loop => res,
            res = outbound_loop => res,
        };

        hub.set_disconnected();
        result
    }

    /// Run a resilient auto-reconnect loop against `bridge_path` until `shutdown_rx` signals `true`.
    pub(crate) async fn run_reconnect_loop(
        bridge_path: PathBuf,
        hub: Arc<ExternalWindowHub>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let mut backoff = Duration::from_millis(150);
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            match Self::connect_and_run_once(&bridge_path, Arc::clone(&hub), shutdown_rx.clone())
                .await
            {
                Ok(()) => {
                    backoff = Duration::from_millis(150);
                }
                Err(err) => {
                    tracing::debug!(
                        path = %bridge_path.display(),
                        %err,
                        "surface bridge disconnected; retrying"
                    );
                }
            }
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(Duration::from_secs(2));
                }
            }
        }
    }
}

/// Fetch `/mnt/sys/win/windows/<window_id>/meta.json` over `sys-win.sock` to enrich tile titles.
async fn fetch_sys_win_meta(win_sock: &Path, window_id: &str) -> Option<SysWinMeta> {
    use alan_ap::{Fid, FileServer, ImportedFileServer, OpenMode};
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    let (read_half, write_half) = UnixStream::connect(win_sock).await.ok()?.into_split();
    let client = ImportedFileServer::new(BufReader::new(read_half), write_half);
    let fid = Fid::fresh();
    let names = vec![
        "windows".to_string(),
        window_id.to_string(),
        "meta.json".to_string(),
    ];
    client.walk(Fid::ROOT, fid, &names).await.ok()?;
    if client.open(fid, OpenMode::Read).await.is_err() {
        let _ = client.clunk(fid).await;
        return None;
    }
    let mut raw = Vec::new();
    let mut offset = 0u64;
    loop {
        match client.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) if raw.len().saturating_add(chunk.len()) <= 64 * 1024 => {
                offset = offset.saturating_add(chunk.len() as u64);
                raw.extend_from_slice(&chunk);
            }
            _ => {
                let _ = client.clunk(fid).await;
                return None;
            }
        }
    }
    let _ = client.clunk(fid).await;
    serde_json::from_slice(&raw).ok()
}

/// Write `"close"` to `/mnt/sys/win/windows/<window_id>/ctl` over `sys-win.sock` (commit-on-clunk).
pub(crate) async fn write_sys_win_close(win_sock: &Path, window_id: &str) -> bool {
    use alan_ap::{Fid, FileServer, ImportedFileServer, OpenMode};
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    let Ok(stream) = UnixStream::connect(win_sock).await else {
        return false;
    };
    let (read_half, write_half) = stream.into_split();
    let client = ImportedFileServer::new(BufReader::new(read_half), write_half);
    let fid = Fid::fresh();
    let names = vec![
        "windows".to_string(),
        window_id.to_string(),
        "ctl".to_string(),
    ];
    if client.walk(Fid::ROOT, fid, &names).await.is_err() {
        return false;
    }
    let wrote = client.open(fid, OpenMode::Write).await.is_ok()
        && client.write(fid, 0, b"close").await.is_ok();
    client.clunk(fid).await.is_ok() && wrote
}

/// Start the surface-bridge background monitor when `sys-surface-bridge.sock` (or `ALAN_SYSFS_DIR`)
/// is present on Unix.
pub(super) fn start_background_bridge_worker() {
    static STARTED: OnceLock<()> = OnceLock::new();
    let Some(bridge_path) = resolve_surface_bridge_socket_path() else {
        return;
    };
    if STARTED.set(()).is_err() {
        return;
    }
    let hub_ref = hub();
    let _ = std::thread::Builder::new()
        .name("alan-surface-bridge".to_string())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                tracing::warn!("failed to create tokio runtime for surface bridge worker");
                return;
            };
            let (_tx, rx) = watch::channel(false);
            rt.block_on(ExternalWindowClient::run_reconnect_loop(
                bridge_path,
                hub_ref,
                rx,
            ));
        });
}
