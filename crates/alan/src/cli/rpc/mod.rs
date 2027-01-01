//! Strict LF-only JSONL external control protocol (`alan rpc`).

pub(crate) mod handler;
pub(crate) mod protocol;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::TrustPosture;
use alan_agent_engine::runtime::EvaluationSurface;
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Request,
    Response, Stat,
};
use alan_os_host::{
    AlanOsHost, EmbedEventStream, HostBootConfig, HostEndpointPaths, HostOwnerKind,
    LocalAttachment, ReifiedMountHandle, SavedProjectGrantStore, SystemStorePaths,
};
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::cli::host::INSTANCE_RUNTIME_DIR_ENV;
use crate::cli::trust::{
    BareTrustArgs, ResolvedBareTrustOptions, apply_boot_trust_options, parse_resume_arg,
    resolve_bare_trust_options,
};

use handler::{RpcContext, execute_rpc_command, resolve_granted_cwd, validate_agent_target};
use protocol::{
    InstanceReadyFrame, RpcResponse, embed_event_to_rpc_events, encode_lf_jsonl_line,
    parse_rpc_request, split_lf_frame,
};

/// Arguments for `alan rpc [--isolated]`.
#[derive(Args, Debug, Clone)]
pub struct RpcArgs {
    /// Attach to an existing live Alan instance (default unless `--isolated` is passed).
    #[arg(long, conflicts_with = "isolated")]
    pub attach: bool,
    /// Boot an independent isolated foreground instance instead of attaching to the canonical instance.
    #[arg(long)]
    pub isolated: bool,
    /// Explicit Alan instance runtime directory (falls back to `ALAN_INSTANCE_RUNTIME_DIR`, then canonical).
    #[arg(long, value_name = "PATH")]
    pub runtime_dir: Option<PathBuf>,
    /// Target Agent Process path inside the mounted namespace.
    #[arg(
        long,
        visible_alias = "agent",
        value_name = "AGENT_PATH",
        default_value = "/agent/root"
    )]
    pub target: String,
    /// Optional read-only macOS loopback NFSv3 reification directory (owner mode on macOS).
    #[arg(long = "reify-ro", value_name = "DIR")]
    pub reify_ro: Option<PathBuf>,
    /// Initial project directory candidate (owner mode; requires explicit `--grant`).
    #[arg(long, value_name = "PATH")]
    pub cwd: Option<PathBuf>,
    /// Do not automatically mount the launch project directory into `/mnt`.
    #[arg(long)]
    pub no_auto_mount: bool,
    /// Do not read or overwrite the durable root rollout pointer for this invocation.
    #[arg(long)]
    pub ephemeral: bool,
    /// Restore the latest selected Root Agent rollout (or explicit rollout id).
    #[arg(long, value_name = "ROLLOUT_ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// Leave the global resume pointer (`metadata/root-rollout`) untouched.
    #[arg(long)]
    pub no_resume_update: bool,
    #[command(flatten)]
    pub trust: BareTrustArgs,
}

/// Read-only `FileServer` adapter over `InProcessTransport` for macOS loopback NFSv3 reification.
pub(crate) struct TransportFileServer(pub(crate) InProcessTransport);

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl FileServer for TransportFileServer {
    fn walk<'a, 'b, 'c>(
        &'a self,
        fid: Fid,
        newfid: Fid,
        names: &'b [String],
    ) -> BoxFuture<'c, Result<Qid, ErrorCode>>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        let names = names.to_vec();
        Box::pin(async move {
            match self.0.call(Request::Walk { fid, newfid, names }).await? {
                Response::Walk { qid } => Ok(qid),
                _ => Err(ErrorCode::Io),
            }
        })
    }
    fn open<'a, 'c>(&'a self, fid: Fid, mode: OpenMode) -> BoxFuture<'c, Result<Qid, ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            if !matches!(mode, OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            match self.0.call(Request::Open { fid, mode }).await? {
                Response::Open { qid } => Ok(qid),
                _ => Err(ErrorCode::Io),
            }
        })
    }
    fn read<'a, 'c>(
        &'a self,
        fid: Fid,
        offset: Offset,
        count: u32,
    ) -> BoxFuture<'c, Result<Vec<u8>, ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            match self.0.call(Request::Read { fid, offset, count }).await? {
                Response::Read { data } => Ok(data),
                _ => Err(ErrorCode::Io),
            }
        })
    }
    fn write<'a, 'b, 'c>(
        &'a self,
        _: Fid,
        _: Offset,
        _: &'b [u8],
    ) -> BoxFuture<'c, Result<u32, ErrorCode>>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async move { Err(ErrorCode::NoAccess) })
    }
    fn stat<'a, 'c>(&'a self, fid: Fid) -> BoxFuture<'c, Result<Stat, ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            match self.0.call(Request::Stat { fid }).await? {
                Response::Stat { stat } => Ok(stat),
                _ => Err(ErrorCode::Io),
            }
        })
    }
    fn create<'a, 'b, 'c>(
        &'a self,
        _: Fid,
        _: Fid,
        _: &'b str,
        _: FileKind,
    ) -> BoxFuture<'c, Result<Qid, ErrorCode>>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async move { Err(ErrorCode::NoAccess) })
    }
    fn remove<'a, 'c>(&'a self, _: Fid) -> BoxFuture<'c, Result<(), ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move { Err(ErrorCode::NoAccess) })
    }
    fn discard<'a, 'c>(&'a self, fid: Fid) -> BoxFuture<'c, Result<(), ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            match self.0.call(Request::Discard { fid }).await? {
                Response::Discard => Ok(()),
                _ => Err(ErrorCode::Io),
            }
        })
    }

    fn clunk<'a, 'c>(&'a self, fid: Fid) -> BoxFuture<'c, Result<(), ErrorCode>>
    where
        'a: 'c,
        Self: 'c,
    {
        Box::pin(async move {
            match self.0.call(Request::Clunk { fid }).await? {
                Response::Clunk => Ok(()),
                _ => Err(ErrorCode::Io),
            }
        })
    }
}

/// Live owned `AlanOsHost` handle managed by `alan rpc` or `alan mcp-serve`.
pub(crate) struct OwnedHostHandle {
    pub(crate) boot_id: Uuid,
    pub(crate) host_pid: u32,
    pub(crate) root_pid: u64,
    pub(crate) shell: Shell,
    pub(crate) reified_mount: Option<ReifiedMountHandle>,
    pub(crate) shutdown_tx: Option<oneshot::Sender<()>>,
    pub(crate) server_task: Option<JoinHandle<Result<()>>>,
}

impl OwnedHostHandle {
    pub(crate) async fn shutdown(mut self) -> Result<()> {
        if let Some(handle) = self.reified_mount.take() {
            handle.unmount().await?;
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            task.await.context("Alan OS host task failed")??;
        }
        Ok(())
    }
}

/// Generate a socket-safe temporary runtime directory for an owned `AlanOsHost`.
pub(crate) fn generated_runtime_dir(temp_root: &Path) -> Result<PathBuf> {
    let instance_name = format!("alan-{}", Uuid::new_v4());
    let candidate = temp_root.join(&instance_name);
    if HostEndpointPaths::from_runtime_dir(&candidate).is_ok() {
        return Ok(candidate);
    }
    let fallback = Path::new("/tmp").join(instance_name);
    HostEndpointPaths::from_runtime_dir(&fallback)?;
    Ok(fallback)
}

/// Boot a foreground `AlanOsHost` with fail-closed grant/posture/reification wiring.
#[allow(clippy::too_many_arguments, reason = "mirrors explicit CLI boot flags")]
pub(crate) async fn boot_owned_host_instance(
    paths: HostEndpointPaths,
    trust_options: ResolvedBareTrustOptions,
    resume_root: bool,
    resume_rollout_id: Option<String>,
    ephemeral: bool,
    no_resume_update: bool,
    explicit_cwd: Option<PathBuf>,
    reify_ro: Option<PathBuf>,
) -> Result<OwnedHostHandle> {
    ensure!(
        !(ephemeral && resume_root),
        "`--ephemeral` cannot be combined with `--resume`"
    );
    let store = SavedProjectGrantStore::system().ok();
    let ambient_cwd = std::env::current_dir().ok();
    let (grant_cwd, _) = resolve_granted_cwd(
        store.as_ref(),
        &trust_options.grants,
        explicit_cwd.as_deref(),
        ambient_cwd.as_deref(),
    )?;
    let candidate_cwd = grant_cwd
        .as_ref()
        .map(|r| r.host_path.clone())
        .or(explicit_cwd)
        .or(ambient_cwd);
    let base_config = apply_boot_trust_options(
        HostBootConfig::product_with_root_resume(resume_root)?
            .with_owner_kind(HostOwnerKind::Isolated),
        trust_options,
        resume_rollout_id,
        ephemeral,
        no_resume_update,
        None,
        EvaluationSurface::Redirected,
    )?;
    let config = if ephemeral {
        base_config.with_project_startup_context(None)
    } else {
        let projects_root = SystemStorePaths::detect()?.projects()?;
        let startup = candidate_cwd
            .as_deref()
            .map(|dir| {
                alan_agent_engine::ProjectStartupContext::resolve_and_load_read_only(
                    &projects_root,
                    dir,
                )
            })
            .transpose()?
            .flatten();
        base_config.with_project_startup_context(startup)
    };
    let host = AlanOsHost::boot(config, paths.clone()).await?;
    let (boot_id, host_pid, root_pid) = (
        host.status().boot_id,
        host.status().pid,
        host.root_pid().as_u64(),
    );
    let (automation, connection) = host.initial_automation().await?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        let _connection = connection;
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let attachment = match LocalAttachment::new(paths.clone()).connect().await {
        Ok(att) => att,
        Err(err) => {
            let _ = shutdown_tx.send(());
            let _ = server_task.await;
            return Err(err);
        }
    };
    let shell = Shell::new(attachment.root.clone());
    if let Some(resolved) = &grant_cwd {
        let cmd = format!(
            "project-cwd-v1 {}",
            json!({ "id": Uuid::new_v4().to_string(), "path": resolved.namespace_path })
        );
        if let Err(err) = shell.write("/agent/root/machine/ctl", cmd.as_bytes()).await {
            let _ = shutdown_tx.send(());
            let _ = server_task.await;
            return Err(anyhow::anyhow!(
                "set initial project-cwd-v1 failed: {err:?}"
            ));
        }
    }
    let reified_mount = match reify_ro {
        Some(dir) => {
            match ReifiedMountHandle::mount_at(dir, Arc::new(TransportFileServer(attachment.root)))
                .await
            {
                Ok(handle) => Some(handle),
                Err(err) => {
                    let _ = shutdown_tx.send(());
                    let _ = server_task.await;
                    return Err(err);
                }
            }
        }
        None => None,
    };
    Ok(OwnedHostHandle {
        boot_id,
        host_pid,
        root_pid,
        shell: Shell::new(automation),
        reified_mount,
        shutdown_tx: Some(shutdown_tx),
        server_task: Some(server_task),
    })
}

/// Run `alan rpc` over process stdin/stdout with strict LF-only JSONL framing.
pub async fn run_rpc(args: RpcArgs) -> Result<()> {
    let target = validate_agent_target(&args.target)?;
    let (signal_tx, signal_rx) = oneshot::channel();
    spawn_signal_listener(signal_tx)?;
    if !args.isolated {
        validate_attach_args(&args)?;
        let paths = resolve_attach_paths(args.runtime_dir.as_deref())?;
        if paths.probe_live_host()?.is_none() {
            let msg = format!(
                "HOST_NOT_RUNNING: No live canonical Alan host is running at {}. Start Alan.app or run `alan host serve` (or pass `--isolated` for an ephemeral instance).",
                paths.socket.display()
            );
            let frame = RpcResponse::err(None, "attach", msg.clone());
            if let Ok(line) = encode_lf_jsonl_line(&frame) {
                let mut stdout = tokio::io::stdout();
                let _ = stdout.write_all(&line).await;
                let _ = stdout.flush().await;
            }
            anyhow::bail!("{msg}");
        }
        let runtime_dir = args
            .runtime_dir
            .clone()
            .or_else(|| {
                std::env::var_os(INSTANCE_RUNTIME_DIR_ENV)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| paths.root.clone());
        let attachment = LocalAttachment::new(paths.clone())
            .connect_automation(&target)
            .await?;
        let ready = InstanceReadyFrame {
            frame_type: "instance_ready",
            mode: "attach",
            runtime_dir: runtime_dir.display().to_string(),
            socket: paths.socket.display().to_string(),
            target: target.clone(),
            boot_id: Some(attachment.boot_id.to_string()),
            pid: Some(attachment.status.pid),
            reified_mount: None,
        };
        let shell = Shell::new(attachment.root.clone());
        let res = run_rpc_with_io(
            shell,
            target,
            None,
            ready,
            spawn_stdin_reader(),
            tokio::io::stdout(),
            signal_rx,
        )
        .await;
        drop(attachment);
        return res;
    }

    let (resume_root, resume_rollout_id) = parse_resume_arg(args.resume.as_deref(), false)?;
    let trust_options = resolve_bare_trust_options(&args.trust, false)?;
    let boot_ceiling = Some(trust_options.posture);
    let no_resume_update = resolve_no_resume_update_flag(args.no_resume_update);
    let (runtime_dir, remove_runtime_dir) = resolve_owner_runtime_dir(args.runtime_dir.as_ref())?;
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
    let owned = boot_owned_host_instance(
        paths.clone(),
        trust_options,
        resume_root,
        resume_rollout_id,
        args.ephemeral,
        no_resume_update,
        args.cwd,
        args.reify_ro,
    )
    .await?;
    let ready = InstanceReadyFrame {
        frame_type: "instance_ready",
        mode: "owner",
        runtime_dir: runtime_dir.display().to_string(),
        socket: paths.socket.display().to_string(),
        target: target.clone(),
        boot_id: Some(owned.boot_id.to_string()),
        pid: Some(owned.host_pid),
        reified_mount: owned
            .reified_mount
            .as_ref()
            .map(|m| m.mount_point().display().to_string()),
    };
    let run_result = run_rpc_with_io(
        owned.shell.clone(),
        target,
        boot_ceiling,
        ready,
        spawn_stdin_reader(),
        tokio::io::stdout(),
        signal_rx,
    )
    .await;
    let shutdown_result = owned.shutdown().await;
    if remove_runtime_dir
        && let Err(err) = std::fs::remove_dir_all(&runtime_dir)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!(
            "alan rpc: failed to remove temporary runtime dir {}: {err}",
            runtime_dir.display()
        );
    }
    run_result?;
    shutdown_result?;
    Ok(())
}

const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const SIGNAL_DRAIN_TIMEOUT: Duration = Duration::from_millis(200);

/// `AsyncRead` adapter fed by a detached OS thread so idle stdin never blocks runtime shutdown.
pub(crate) struct ChannelStdinReader {
    rx: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    pending: Vec<u8>,
    offset: usize,
}

impl AsyncRead for ChannelStdinReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if buf.remaining() == 0 {
            return std::task::Poll::Ready(Ok(()));
        }
        if self.offset < self.pending.len() {
            let avail = &self.pending[self.offset..];
            let n = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..n]);
            self.offset += n;
            if self.offset >= self.pending.len() {
                self.pending.clear();
                self.offset = 0;
            }
            return std::task::Poll::Ready(Ok(()));
        }
        match self.rx.poll_recv(cx) {
            std::task::Poll::Ready(Some(Ok(chunk))) => {
                let n = chunk.len().min(buf.remaining());
                buf.put_slice(&chunk[..n]);
                if n < chunk.len() {
                    self.pending = chunk;
                    self.offset = n;
                }
                std::task::Poll::Ready(Ok(()))
            }
            std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Err(err)),
            std::task::Poll::Ready(None) => std::task::Poll::Ready(Ok(())),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

/// Bridge a blocking `std::io::Read` onto a detached OS thread outside Tokio's blocking pool.
pub(crate) fn spawn_channel_reader<R: std::io::Read + Send + 'static>(
    mut reader: R,
) -> ChannelStdinReader {
    let (tx, rx) = mpsc::channel(32);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match std::io::Read::read(&mut reader, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });
    ChannelStdinReader {
        rx,
        pending: Vec::new(),
        offset: 0,
    }
}

/// Spawn a cancellable stdin reader for stdio servers (`alan rpc`, `alan mcp-serve`).
pub(crate) fn spawn_stdin_reader() -> ChannelStdinReader {
    spawn_channel_reader(std::io::stdin())
}

/// Spawn a background task draining LF-delimited frames to `writer`.
pub(crate) fn spawn_line_writer<W>(
    mut writer: W,
) -> (
    mpsc::Sender<Vec<u8>>,
    JoinHandle<std::result::Result<(), std::io::Error>>,
)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(256);
    let writer_task = tokio::spawn(async move {
        while let Some(line) = write_rx.recv().await {
            writer.write_all(&line).await?;
            writer.flush().await?;
        }
        Ok(())
    });
    (write_tx, writer_task)
}

/// Drain and join the stdout writer within a bounded window, aborting it if the consumer stalls.
pub(crate) async fn finish_line_writer(
    write_tx: mpsc::Sender<Vec<u8>>,
    mut writer_task: JoinHandle<std::result::Result<(), std::io::Error>>,
    signaled: bool,
    context_label: &str,
) -> Result<()> {
    drop(write_tx);
    let timeout = if signaled {
        SIGNAL_DRAIN_TIMEOUT
    } else {
        SHUTDOWN_DRAIN_TIMEOUT
    };
    match tokio::time::timeout(timeout, &mut writer_task).await {
        Ok(join_res) => join_res
            .with_context(|| format!("{context_label} stdout writer task failed"))?
            .with_context(|| format!("write {context_label} stdout failed")),
        Err(_) => {
            writer_task.abort();
            let _ = writer_task.await;
            Ok(())
        }
    }
}

/// Core testable `alan rpc` loop running over arbitrary async byte streams.
pub(crate) async fn run_rpc_with_io<R, W>(
    shell: Shell,
    target: String,
    boot_ceiling: Option<TrustPosture>,
    ready: InstanceReadyFrame,
    mut reader: R,
    writer: W,
    mut shutdown_rx: oneshot::Receiver<()>,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut stream = EmbedEventStream::open(shell.clone(), target.clone()).await?;
    let (write_tx, writer_task) = spawn_line_writer(writer);
    write_tx
        .send(encode_lf_jsonl_line(&ready)?)
        .await
        .context("send instance_ready frame")?;

    let (ev_stop_tx, mut ev_stop_rx) = oneshot::channel::<()>();
    let ev_write_tx = write_tx.clone();
    let mut events_task = tokio::spawn(async move {
        let mut active_turn_id: Option<String> = None;
        loop {
            tokio::select! {
                biased;
                _ = &mut ev_stop_rx => break,
                event = stream.next_event() => match event {
                    Ok(embed_ev) => {
                        for rpc_ev in embed_event_to_rpc_events(embed_ev, &mut active_turn_id) {
                            if let Ok(line) = encode_lf_jsonl_line(&rpc_ev) {
                                tokio::select! {
                                    biased;
                                    _ = &mut ev_stop_rx => return,
                                    sent = ev_write_tx.send(line) => {
                                        if sent.is_err() {
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => { eprintln!("alan rpc: event stream ended: {err:#}"); break; }
                }
            }
        }
    });

    let ctx = RpcContext {
        shell,
        default_target: target,
        boot_ceiling,
    };
    let mut stdin_buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut signaled = false;
    let loop_result: Result<()> = 'rpc_loop: loop {
        while let Some(frame) = split_lf_frame(&mut stdin_buf) {
            if frame.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let resp = match parse_rpc_request(&frame) {
                Ok(req) => execute_rpc_command(&ctx, req.id, &req.command, req.payload).await,
                Err(msg) => RpcResponse::err_with_code(
                    None,
                    "parse",
                    "PARSE_ERROR",
                    msg,
                    Some(
                        "Send a single-line LF-terminated JSON object with a non-empty string `command` field.",
                    ),
                ),
            };
            let line = encode_lf_jsonl_line(&resp)?;
            tokio::select! {
                biased;
                _ = &mut shutdown_rx => {
                    signaled = true;
                    break 'rpc_loop Ok(());
                }
                sent = write_tx.send(line) => {
                    if sent.is_err() {
                        break 'rpc_loop Ok(());
                    }
                }
            }
        }
        tokio::select! {
            _ = &mut shutdown_rx => {
                signaled = true;
                break Ok(());
            }
            read_res = reader.read(&mut chunk) => match read_res {
                Ok(0) => {
                    if !stdin_buf.is_empty() && !stdin_buf.iter().all(|b| b.is_ascii_whitespace()) {
                        if stdin_buf.last() == Some(&b'\r') { stdin_buf.pop(); }
                        let resp = match parse_rpc_request(&stdin_buf) {
                            Ok(req) => execute_rpc_command(&ctx, req.id, &req.command, req.payload).await,
                            Err(msg) => RpcResponse::err_with_code(
                                None,
                                "parse",
                                "PARSE_ERROR",
                                msg,
                                Some(
                                    "Send a single-line LF-terminated JSON object with a non-empty string `command` field.",
                                ),
                            ),
                        };
                        let line = encode_lf_jsonl_line(&resp)?;
                        tokio::select! {
                            biased;
                            _ = &mut shutdown_rx => {
                                signaled = true;
                            }
                            _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, write_tx.send(line)) => {}
                        }
                    }
                    break Ok(());
                }
                Ok(n) => stdin_buf.extend_from_slice(&chunk[..n]),
                Err(err) => break Err(err).context("read rpc stdin"),
            }
        }
    };
    let _ = ev_stop_tx.send(());
    let drain_timeout = if signaled {
        SIGNAL_DRAIN_TIMEOUT
    } else {
        SHUTDOWN_DRAIN_TIMEOUT
    };
    if tokio::time::timeout(drain_timeout, &mut events_task)
        .await
        .is_err()
    {
        events_task.abort();
        let _ = events_task.await;
    }
    finish_line_writer(write_tx, writer_task, signaled, "rpc").await?;
    loop_result
}

fn validate_attach_args(args: &RpcArgs) -> Result<()> {
    ensure!(
        !args.ephemeral
            && args.resume.is_none()
            && !args.no_resume_update
            && args.cwd.is_none()
            && !args.no_auto_mount
            && args.reify_ro.is_none()
            && !args.trust.smart
            && !args.trust.trust
            && !args.trust.unsafe_host_account
            && args.trust.guardian_profile.is_none()
            && args.trust.smart_profile.is_none()
            && args.trust.grants.is_empty()
            && args.trust.packages.is_empty()
            && args.trust.fileservers.is_empty(),
        "owner boot flags require `--isolated` (attach-first is the default)"
    );
    Ok(())
}

pub(crate) fn resolve_attach_paths(explicit: Option<&Path>) -> Result<HostEndpointPaths> {
    if let Some(dir) = explicit {
        return HostEndpointPaths::resolve(Some(dir));
    }
    if let Some(dir) = std::env::var_os(INSTANCE_RUNTIME_DIR_ENV).filter(|v| !v.is_empty()) {
        return HostEndpointPaths::resolve(Some(&PathBuf::from(dir)));
    }
    HostEndpointPaths::canonical()
}

fn resolve_owner_runtime_dir(explicit: Option<&PathBuf>) -> Result<(PathBuf, bool)> {
    if let Some(dir) = explicit {
        return Ok((dir.clone(), false));
    }
    if let Some(dir) = std::env::var_os(INSTANCE_RUNTIME_DIR_ENV) {
        return Ok((PathBuf::from(dir), false));
    }
    Ok((generated_runtime_dir(&std::env::temp_dir())?, true))
}

fn resolve_no_resume_update_flag(flag: bool) -> bool {
    flag || std::env::var("ALAN_NO_RESUME").ok().is_some_and(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
    })
}

pub(crate) fn spawn_signal_listener(tx: oneshot::Sender<()>) -> Result<()> {
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    tokio::spawn(async move {
        tokio::select! {
            _ = sigint.recv() => {}
            _ = sigterm.recv() => {}
            _ = sighup.recv() => {}
        }
        let _ = tx.send(());
    });
    Ok(())
}
