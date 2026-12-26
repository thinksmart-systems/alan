//! Local same-UID Unix-socket `aP` bridge for attaching to a paired remote peer over Iroh QUIC.
//!
//! Exposes strictly the raw `attach_client` `aP` byte stream handed off by `/srv/remote-access`
//! (never exposes local Host Command Plane ops or a non-`aP` semantic API), so `Alan.app` can
//! attach to paired remote Macs with zero `iroh` dependency in the GUI crate.
#![allow(
    unsafe_code,
    reason = "POSIX flock, geteuid, and getpeereid/SO_PEERCRED syscalls for private same-UID proxy socket"
)]

use std::fs::{File, OpenOptions};
use std::future::Future;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_ap::export_file_server;
use alan_os_host::remote_iroh::{
    IrohRemoteClient, RemoteAttachedNamespace, RemoteHostOffline, RemoteHostStore,
};
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::companion_bridge::{
    CompanionBridgeSession, CompanionExportTarget, PlatformFactory, default_platform_factory,
    spawn_stdin_lines, write_bridge_event,
};

const MAX_PROXY_HANDSHAKE_BYTES: usize = 4 * 1024;
const PROTOCOL_VERSION: u16 = 4;

#[derive(Debug, Serialize)]
struct RemoteReadyEvent {
    #[serde(rename = "type")]
    event_type: &'static str,
    peer_id: String,
    device_label: String,
    lease_id: String,
    entry_pid: u64,
    transport_path: String,
    boot_id: String,
    pid: u32,
    runtime_dir: String,
    socket: String,
}

#[derive(Debug, Serialize)]
struct RemoteErrorEvent {
    #[serde(rename = "type")]
    event_type: &'static str,
    offline: bool,
    peer: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct ProxyHandshake {
    op: String,
}

/// Connect to a paired remote peer over Iroh `aP` and expose its namespace on a private
/// same-UID local Unix socket until the remote link drops, stdin closes, or a signal arrives.
pub(crate) async fn run_proxy(
    store: &RemoteHostStore,
    peer: String,
    lease: Option<String>,
    relays: Vec<String>,
    timeout_secs: u64,
) -> Result<()> {
    let relay_cfg = super::remote::resolve_relay_config(store, relays)?;
    let timeout = Duration::from_secs(timeout_secs.clamp(3, 60));
    let mut stdout = tokio::io::stdout();

    let attached =
        match IrohRemoteClient::connect_peer(store, &peer, relay_cfg, lease.as_deref(), timeout)
            .await
        {
            Ok(attached) => attached,
            Err(err) => {
                let offline = err.downcast_ref::<RemoteHostOffline>().is_some()
                    || err
                        .chain()
                        .any(|cause| cause.downcast_ref::<RemoteHostOffline>().is_some());
                let event = RemoteErrorEvent {
                    event_type: "remote_error",
                    offline,
                    peer,
                    reason: format!("{err:#}"),
                };
                if let Ok(mut line) = serde_json::to_string(&event) {
                    line.push('\n');
                    let _ = stdout.write_all(line.as_bytes()).await;
                    let _ = stdout.flush().await;
                }
                return Err(err);
            }
        };

    let cmd_rx = spawn_stdin_lines();
    serve_remote_proxy_with_commands(attached, &mut stdout, cmd_rx, default_platform_factory())
        .await
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "convenience wrapper retained for tests that drive EOF without companion commands"
    )
)]
pub(crate) async fn serve_remote_proxy<W, E>(
    attached: RemoteAttachedNamespace,
    readiness_out: &mut W,
    eof_signal: E,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
    E: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        eof_signal.await;
        drop(tx);
    });
    serve_remote_proxy_with_commands(attached, readiness_out, rx, default_platform_factory()).await
}

pub(crate) async fn serve_remote_proxy_with_commands<W>(
    attached: RemoteAttachedNamespace,
    readiness_out: &mut W,
    mut cmd_rx: mpsc::UnboundedReceiver<String>,
    platform_factory: PlatformFactory,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let shell = Shell::new(attached.root.clone());
    let boot_id = String::from_utf8(
        shell
            .cat("/proc/host/boot_id")
            .await
            .map_err(|code| anyhow::anyhow!("read remote /proc/host/boot_id failed: {code:?}"))?,
    )
    .context("remote /proc/host/boot_id is not UTF-8")?
    .trim()
    .to_string();
    ensure!(
        !boot_id.is_empty(),
        "remote host returned empty /proc/host/boot_id"
    );
    let state = String::from_utf8(
        shell
            .cat("/proc/host/state")
            .await
            .map_err(|code| anyhow::anyhow!("read remote /proc/host/state failed: {code:?}"))?,
    )
    .context("remote /proc/host/state is not UTF-8")?;
    ensure!(
        state.trim() == "ready",
        "remote host namespace is not ready ({})",
        state.trim()
    );

    let (runtime_dir, _lock, socket_path, listener) = prepare_proxy_endpoint(&boot_id)?;
    let _cleanup = TempDirCleanup(runtime_dir.clone());

    let peer_id = attached.peer_id.clone();
    let ready = RemoteReadyEvent {
        event_type: "remote_ready",
        peer_id: peer_id.clone(),
        device_label: attached.device_label.clone(),
        lease_id: attached.lease_id.clone(),
        entry_pid: attached.entry_pid,
        transport_path: attached.transport_path.clone(),
        boot_id,
        pid: std::process::id(),
        runtime_dir: runtime_dir.display().to_string(),
        socket: socket_path.display().to_string(),
    };
    let mut line = serde_json::to_string(&ready).context("serialize remote_ready event")?;
    line.push('\n');
    readiness_out
        .write_all(line.as_bytes())
        .await
        .context("write remote_ready line")?;
    readiness_out.flush().await.context("flush remote_ready")?;

    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .context("listen for SIGINT")?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("listen for SIGTERM")?;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("listen for SIGHUP")?;

    let mut connections = JoinSet::new();
    let root = attached.root.clone();
    let attached = Arc::new(attached);
    let (companion_event_tx, mut companion_event_rx) = mpsc::unbounded_channel();
    let mut companion = CompanionBridgeSession::with_platform_factory(
        CompanionExportTarget::Remote {
            attached: Arc::clone(&attached),
        },
        companion_event_tx,
        platform_factory,
    );
    let mut companion_poll = tokio::time::interval(Duration::from_millis(150));
    {
        let closed_ref = Arc::clone(&attached);
        let remote_closed = async move { closed_ref.closed().await };
        tokio::pin!(remote_closed);
        loop {
            tokio::select! {
                _ = interrupt.recv() => break,
                _ = terminate.recv() => break,
                _ = hangup.recv() => break,
                reason = &mut remote_closed => {
                    tracing::info!(peer_id = %peer_id, %reason, "remote Iroh attachment closed");
                    break;
                }
                maybe_line = cmd_rx.recv() => {
                    let Some(line) = maybe_line else {
                        break;
                    };
                    companion.handle_line(&line).await;
                }
                Some(event) = companion_event_rx.recv() => {
                    if write_bridge_event(readiness_out, &event).await.is_err() {
                        break;
                    }
                }
                Some(delivery) = companion.recv_pending_activation(), if companion.has_pending_activation() => {
                    companion.finish_pending_activation(delivery).await;
                }
                _ = companion_poll.tick(), if companion.is_active() => {
                    companion.poll_active_exit().await;
                }
                accepted = listener.accept() => {
                    let (stream, _) = accepted.context("accept local remote-proxy aP client")?;
                    if peer_uid(&stream)? != current_uid() {
                        tracing::warn!("rejected remote-proxy attachment from foreign uid");
                        continue;
                    }
                    let root = root.clone();
                    connections.spawn(async move {
                        if let Err(error) = serve_local_client(stream, root).await {
                            tracing::debug!(%error, "remote-proxy client stream ended");
                        }
                    });
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    }

    companion.shutdown().await;
    drop(companion);
    connections.abort_all();
    while connections.join_next().await.is_some() {}
    if let Some(attached) = Arc::into_inner(attached) {
        attached.disconnect().await;
    }
    Ok(())
}

async fn serve_local_client(
    mut stream: UnixStream,
    root: alan_ap::InProcessTransport,
) -> Result<()> {
    let req: ProxyHandshake = tokio::time::timeout(Duration::from_secs(5), async {
        let len = stream.read_u32().await? as usize;
        ensure!(
            len > 0 && len <= MAX_PROXY_HANDSHAKE_BYTES,
            "invalid remote-proxy handshake size"
        );
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf).await?;
        serde_json::from_slice(&buf).context("decode remote-proxy handshake")
    })
    .await
    .context("timed out reading remote-proxy handshake")??;
    ensure!(
        req.op == "attach_client",
        "remote-proxy accepts only `attach_client` aP streams (got `{}`)",
        req.op
    );
    let (read, write) = stream.into_split();
    let server: Arc<dyn alan_ap::FileServer> = Arc::new(super::rpc::TransportFileServer(root));
    export_file_server(server, BufReader::new(read), write).await?;
    Ok(())
}

fn prepare_proxy_endpoint(boot_id: &str) -> Result<(PathBuf, File, PathBuf, UnixListener)> {
    // Prefix `alanr-` intentionally differs from `alan-` so local instance discovery
    // does not list private GUI remote proxy sockets as local `--isolated` hosts.
    let short = &uuid::Uuid::new_v4().simple().to_string()[..12];
    let runtime_dir = Path::new("/tmp").join(format!("alanr-{short}"));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&runtime_dir)
        .with_context(|| format!("create remote-proxy dir {}", runtime_dir.display()))?;
    std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700))?;

    let lock_path = runtime_dir.join("host.lock");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .with_context(|| format!("open remote-proxy lock {}", lock_path.display()))?;
    // SAFETY: `lock_file` owns a valid file descriptor for the duration of the flock call.
    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    ensure!(rc == 0, "failed to acquire remote-proxy lock");

    let socket_path = runtime_dir.join("namespace.ap.sock");
    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("bind remote-proxy socket {}", socket_path.display()))?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;

    let status_path = runtime_dir.join("host.json");
    let status = serde_json::json!({
        "version": 2,
        "local_attachment_protocol_version": PROTOCOL_VERSION,
        "boot_id": boot_id,
        "pid": std::process::id(),
        "owner_kind": "remote_proxy",
        "readiness": "ready",
        "socket": socket_path,
    });
    let mut status_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&status_path)
        .with_context(|| format!("write remote-proxy status {}", status_path.display()))?;
    serde_json::to_writer(&mut status_file, &status)?;
    status_file.sync_all()?;

    Ok((runtime_dir, lock_file, socket_path, listener))
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: descriptor and both output pointers are valid.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result == 0 {
        Ok(uid)
    } else {
        Err(std::io::Error::last_os_error()).context("read Unix peer identity")
    }
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: descriptor and buffer/length pair are valid.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    if result == 0 {
        Ok(credentials.uid)
    } else {
        Err(std::io::Error::last_os_error()).context("read Unix peer credentials")
    }
}
