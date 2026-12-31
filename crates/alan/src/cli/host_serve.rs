//! Headless foreground host command (`alan host serve [--reify-ro <DIR>]`).
//!
//! Boots a foreground `AlanOsHost` without a TUI, exposes `namespace.ap.sock`,
//! optionally projects a read-only macOS loopback NFSv3 tree, prints one LF-terminated
//! `instance_ready` JSON object to stdout, and shuts down cleanly on stdin EOF or
//! `SIGINT`/`SIGTERM`/`SIGHUP`.

use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::Arc;

use alan_agent_engine::runtime::EvaluationSurface;
use alan_os_host::{
    AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths, HostOwnerKind,
    LocalAttachment, SystemStorePaths,
};
use anyhow::{Context, Result};
use clap::Args;
use serde::Serialize;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Arguments for `alan host serve`.
#[derive(Args, Debug, Clone, Default)]
pub struct HostServeArgs {
    /// Optional macOS loopback NFSv3 read-only mount directory for `/agent`, `/proc`, `/mnt`, `/srv`.
    #[arg(long = "reify-ro", value_name = "DIR")]
    pub reify_ro: Option<PathBuf>,
    /// Initial project directory candidate offered for auto-mount and Project Ledger startup context.
    #[arg(long, value_name = "PATH")]
    pub cwd: Option<PathBuf>,
    /// Do not automatically mount the launch project directory into `/mnt`.
    #[arg(long)]
    pub no_auto_mount: bool,
    /// Boot an independent isolated foreground instance instead of targeting the canonical runtime directory.
    #[arg(long)]
    pub isolated: bool,
    /// Do not read or overwrite the durable root rollout pointer for this invocation.
    #[arg(long)]
    pub ephemeral: bool,
    /// Restore the latest selected Root Agent rollout (or explicit rollout id) for this invocation.
    #[arg(long, value_name = "ROLLOUT_ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// Leave the global resume pointer (`metadata/root-rollout`) untouched (also `ALAN_NO_RESUME=1`).
    #[arg(long)]
    pub no_resume_update: bool,
    /// Isolate per-app durable state under `<System Store>/apps/<APP_ID>/` while sharing global
    /// Connection Service profiles and Host Store credentials (ADR-0069).
    #[arg(long = "app-id", value_name = "APP_ID")]
    pub app_id: Option<String>,
    /// Explicit absolute directory for isolated per-app durable state (overrides `--app-id` path),
    /// while still sharing global Connection Service profiles and Host Store credentials (ADR-0069).
    #[arg(long = "state-dir", value_name = "DIR")]
    pub state_dir: Option<PathBuf>,
    /// Optional Agent Definition directory (`agent.toml`, `persona/`, `skills/`, `policy.yaml`)
    /// snapshotted into `/lib/agents/root`.
    #[arg(long = "definition", value_name = "DIR")]
    pub definition: Option<PathBuf>,
    /// Repeatable app-exported `aP` Unix socket mount (`<NS_PATH>=<UNIX_SOCK>[:ro|:rw]`).
    #[arg(long = "mount", value_name = "NS_PATH=SOCK[:ro|:rw]")]
    pub mounts: Vec<String>,
    /// Explicitly opt in to Remote Reachability over Iroh `aP` (`alan/ap/1` + `alan/pair/1`).
    #[arg(long)]
    pub remote: bool,
    /// Custom self-hosted `iroh-relay` URLs when `--remote` is enabled (repeatable).
    #[arg(long = "relay", value_name = "URL", requires = "remote")]
    pub relays: Vec<String>,
    /// Ignore stdin EOF and stay alive until SIGINT/SIGTERM/SIGHUP (for systemd/supervisors).
    #[arg(long = "no-stdin-eof")]
    pub no_stdin_eof: bool,
    #[command(flatten)]
    pub trust: super::trust::BareTrustArgs,
}

#[derive(Debug, Serialize)]
struct InstanceReadyEvent<'a> {
    #[serde(rename = "type")]
    event_type: &'static str,
    boot_id: uuid::Uuid,
    pid: u32,
    runtime_dir: String,
    socket: String,
    root_pid: u64,
    trust_posture: &'a str,
    reified_mount: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sleep_assertion: Option<alan_os_host::remote_iroh::SleepAssertionStatus>,
}

#[cfg(target_os = "macos")]
struct TransportFileServer(alan_ap::InProcessTransport);

#[cfg(target_os = "macos")]
impl alan_ap::FileServer for TransportFileServer {
    fn walk<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
        newfid: alan_ap::Fid,
        names: &'life1 [String],
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<alan_ap::Qid, alan_ap::ErrorCode>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        let names = names.to_vec();
        Box::pin(async move {
            match transport
                .call(alan_ap::Request::Walk { fid, newfid, names })
                .await?
            {
                alan_ap::Response::Walk { qid } => Ok(qid),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn open<'life0, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
        mode: alan_ap::OpenMode,
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<alan_ap::Qid, alan_ap::ErrorCode>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        Box::pin(async move {
            match transport.call(alan_ap::Request::Open { fid, mode }).await? {
                alan_ap::Response::Open { qid } => Ok(qid),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn read<'life0, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
        offset: alan_ap::Offset,
        count: u32,
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<Vec<u8>, alan_ap::ErrorCode>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        Box::pin(async move {
            match transport
                .call(alan_ap::Request::Read { fid, offset, count })
                .await?
            {
                alan_ap::Response::Read { data } => Ok(data),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn write<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
        offset: alan_ap::Offset,
        data: &'life1 [u8],
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<u32, alan_ap::ErrorCode>> + Send + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        let data = data.to_vec();
        Box::pin(async move {
            match transport
                .call(alan_ap::Request::Write { fid, offset, data })
                .await?
            {
                alan_ap::Response::Write { count } => Ok(count),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn stat<'life0, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<alan_ap::Stat, alan_ap::ErrorCode>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        Box::pin(async move {
            match transport.call(alan_ap::Request::Stat { fid }).await? {
                alan_ap::Response::Stat { stat } => Ok(stat),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn create<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
        newfid: alan_ap::Fid,
        name: &'life1 str,
        kind: alan_ap::FileKind,
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = std::result::Result<alan_ap::Qid, alan_ap::ErrorCode>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        let name = name.to_string();
        Box::pin(async move {
            match transport
                .call(alan_ap::Request::Create {
                    fid,
                    newfid,
                    name,
                    kind,
                })
                .await?
            {
                alan_ap::Response::Create { qid } => Ok(qid),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn remove<'life0, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = std::result::Result<(), alan_ap::ErrorCode>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        Box::pin(async move {
            match transport.call(alan_ap::Request::Remove { fid }).await? {
                alan_ap::Response::Remove => Ok(()),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }

    fn clunk<'life0, 'async_trait>(
        &'life0 self,
        fid: alan_ap::Fid,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = std::result::Result<(), alan_ap::ErrorCode>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let transport = self.0.clone();
        Box::pin(async move {
            match transport.call(alan_ap::Request::Clunk { fid }).await? {
                alan_ap::Response::Clunk => Ok(()),
                _ => Err(alan_ap::ErrorCode::Io),
            }
        })
    }
}

/// Resolve the runtime directory for `alan host serve`:
/// `--isolated` / `--app-id` / `--state-dir` -> fresh temp dir (never canonical),
/// `ALAN_INSTANCE_RUNTIME_DIR` -> explicit dir, else canonical.
pub(crate) fn resolve_serve_runtime_dir(
    isolated: bool,
    app_id: Option<&str>,
    state_dir: Option<&Path>,
) -> Result<(HostEndpointPaths, PathBuf, bool)> {
    resolve_serve_runtime_dir_with_env(
        isolated,
        app_id,
        state_dir,
        std::env::var_os(super::host::INSTANCE_RUNTIME_DIR_ENV).as_deref(),
    )
}

fn resolve_serve_runtime_dir_with_env(
    isolated: bool,
    app_id: Option<&str>,
    state_dir: Option<&Path>,
    env_runtime_dir: Option<&std::ffi::OsStr>,
) -> Result<(HostEndpointPaths, PathBuf, bool)> {
    if isolated || app_id.is_some() || state_dir.is_some() {
        let runtime_dir = generated_runtime_dir(&std::env::temp_dir())?;
        let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
        return Ok((paths, runtime_dir, true));
    }
    if let Some(runtime_dir) = env_runtime_dir
        && !runtime_dir.is_empty()
    {
        let dir = PathBuf::from(runtime_dir);
        let paths = HostEndpointPaths::resolve(Some(&dir))?;
        return Ok((paths, dir, false));
    }
    let paths = HostEndpointPaths::canonical()?;
    let runtime_dir = paths.root.clone();
    Ok((paths, runtime_dir, false))
}

pub(crate) fn generated_runtime_dir(temp_root: &Path) -> Result<PathBuf> {
    let instance_name = format!("alan-{}", uuid::Uuid::new_v4());
    let runtime_dir = temp_root.join(&instance_name);
    if HostEndpointPaths::from_runtime_dir(&runtime_dir).is_ok() {
        return Ok(runtime_dir);
    }

    // macOS's sockaddr path is short; its default TMPDIR can exceed that limit.
    let runtime_dir = Path::new("/tmp").join(instance_name);
    HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
    Ok(runtime_dir)
}

fn validate_reify_ro_dir(reify_ro: Option<PathBuf>) -> Result<Option<PathBuf>> {
    let Some(raw) = reify_ro else {
        return Ok(None);
    };
    #[cfg(not(target_os = "macos"))]
    {
        let _ = raw;
        anyhow::bail!("`--reify-ro` is only supported on macOS");
    }
    #[cfg(target_os = "macos")]
    {
        let abs = if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir()
                .context("resolve current directory for `--reify-ro`")?
                .join(raw)
        };
        if let Ok(meta) = std::fs::metadata(&abs) {
            anyhow::ensure!(
                meta.is_dir(),
                "`--reify-ro` path exists and is not a directory: `{}`",
                abs.display()
            );
        }
        Ok(Some(abs))
    }
}

fn validate_explicit_cwd(cwd: Option<&Path>) -> Result<Option<PathBuf>> {
    cwd.map(|raw| {
        let meta = std::fs::metadata(raw)
            .with_context(|| format!("inspect --cwd path `{}`", raw.display()))?;
        anyhow::ensure!(
            meta.is_dir(),
            "`--cwd` path is not a directory: `{}`",
            raw.display()
        );
        std::fs::canonicalize(raw)
            .with_context(|| format!("canonicalize --cwd path `{}`", raw.display()))
    })
    .transpose()
}

fn resolve_app_state_store(
    state_dir: Option<&Path>,
    app_id: Option<&str>,
) -> Result<Option<SystemStorePaths>> {
    if let Some(dir) = state_dir {
        return Ok(Some(SystemStorePaths::from_root(dir)?));
    }
    if let Some(id) = app_id {
        let global = SystemStorePaths::detect()?;
        return Ok(Some(global.app_state(id)?));
    }
    Ok(None)
}

fn should_auto_mount_cwd(candidate: &Path) -> bool {
    let canonical = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    if !canonical.is_dir() || canonical == Path::new("/") {
        return false;
    }
    if let Some(home) = dirs::home_dir() {
        let canonical_home = std::fs::canonicalize(&home).unwrap_or(home);
        if canonical == canonical_home {
            return false;
        }
    }
    for blocked_tmp in [PathBuf::from("/tmp"), std::env::temp_dir()] {
        let canonical_tmp = std::fs::canonicalize(&blocked_tmp).unwrap_or(blocked_tmp);
        if canonical == canonical_tmp {
            return false;
        }
    }
    true
}

async fn auto_mount_cwd(
    paths: &HostEndpointPaths,
    boot_id: uuid::Uuid,
    candidate: &Path,
    root_transport: alan_ap::InProcessTransport,
) {
    let canonical = match std::fs::canonicalize(candidate) {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(%error, path = %candidate.display(), "failed to canonicalize initial project cwd");
            return;
        }
    };
    let host = HostCommandPlane::new(paths.clone());
    let mounted = match host
        .mount_project(
            uuid::Uuid::new_v4(),
            boot_id,
            canonical,
            alan_service_manager::HostMountAccess::ReadWrite,
        )
        .await
    {
        Ok(mounted) => mounted,
        Err(error) => {
            tracing::warn!(%error, "auto-mount of initial cwd skipped");
            return;
        }
    };
    let command = format!(
        "project-cwd-v1 {}",
        serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "path": mounted.grant.namespace_path,
        })
    );
    if let Err(error) = alan_shell::Shell::new(root_transport)
        .write("/agent/root/machine/ctl", command.as_bytes())
        .await
    {
        tracing::warn!(%error, "failed to write initial project-cwd-v1 control");
    }
}

async fn wait_for_stdin_eof(eof_rx: Option<tokio::sync::oneshot::Receiver<()>>) {
    match eof_rx {
        Some(rx) => {
            let _ = rx.await;
        }
        None => std::future::pending::<()>().await,
    }
}

fn spawn_stdin_eof_signal() -> tokio::sync::oneshot::Receiver<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Detached OS thread so blocked stdin reads never stall Tokio runtime shutdown.
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(());
    });
    rx
}

fn escape_json_line_separators(raw: String) -> String {
    if !raw.contains('\u{2028}') && !raw.contains('\u{2029}') {
        return raw;
    }
    raw.replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Execute `alan host serve`.
pub async fn run(args: HostServeArgs) -> Result<()> {
    let reify_ro = validate_reify_ro_dir(args.reify_ro)?;
    let (resume_root, resume_rollout_id) =
        super::trust::parse_resume_arg(args.resume.as_deref(), false)?;
    anyhow::ensure!(
        !(args.ephemeral && resume_root),
        "`--ephemeral` cannot be combined with `--resume`"
    );
    let explicit_cwd = validate_explicit_cwd(args.cwd.as_deref())?;
    let parsed_mounts: Vec<super::host_serve_mounts::ParsedExternalMount> = args
        .mounts
        .iter()
        .map(|raw| super::host_serve_mounts::parse_external_mount(raw))
        .collect::<Result<_>>()?;
    let app_state_store =
        resolve_app_state_store(args.state_dir.as_deref(), args.app_id.as_deref())?;
    let no_resume_update = super::dispatch::resolve_no_resume_update(
        args.no_resume_update,
        std::env::var("ALAN_NO_RESUME").ok().as_deref(),
    );
    let trust_options = super::trust::resolve_bare_trust_options(&args.trust, false)?;

    let effective_isolated = args.isolated || args.app_id.is_some() || args.state_dir.is_some();
    let (paths, runtime_dir, remove_runtime_dir) = resolve_serve_runtime_dir(
        args.isolated,
        args.app_id.as_deref(),
        args.state_dir.as_deref(),
    )?;

    let ambient_cwd = std::env::current_dir().ok();
    let candidate_cwd = explicit_cwd.or(ambient_cwd);

    let owner_kind = if effective_isolated {
        HostOwnerKind::Isolated
    } else {
        HostOwnerKind::Headless
    };
    let mut base_config = super::trust::apply_boot_trust_options(
        HostBootConfig::product_with_app_options(
            resume_root,
            app_state_store.clone(),
            args.definition.as_deref(),
        )?
        .with_owner_kind(owner_kind),
        trust_options,
        resume_rollout_id,
        args.ephemeral,
        no_resume_update,
        None,
        EvaluationSurface::Redirected,
    )?;
    for mount_spec in &parsed_mounts {
        let (ns_path, server, access) =
            super::host_serve_mounts::connect_external_mount(mount_spec).await?;
        base_config = base_config.with_namespace_mount(ns_path, server, access);
    }
    let config = if args.ephemeral {
        base_config
    } else {
        let store = match app_state_store {
            Some(isolated) => isolated,
            None => SystemStorePaths::detect()?,
        };
        let projects_root = store.projects()?;
        if let Some(dir) = candidate_cwd.as_deref() {
            let startup_context =
                alan_agent_engine::ProjectStartupContext::resolve_and_load_read_only(
                    &projects_root,
                    dir,
                )?;
            base_config.with_project_startup_context(startup_context)
        } else {
            base_config
        }
    };

    let remote_options = if args.remote {
        let store = alan_os_host::remote_iroh::RemoteHostStore::detect()?;
        let relay = super::remote::resolve_relay_config(&store, args.relays)?;
        let host_cfg = store.load_config()?;
        Some((
            store,
            alan_os_host::remote_iroh::IrohTransportConfig {
                relay,
                host_label: alan_os_host::remote_iroh::default_device_label(),
                prevent_idle_sleep_on_ac: host_cfg.prevent_idle_sleep_on_ac,
            },
        ))
    } else {
        None
    };

    let eof_rx = (!args.no_stdin_eof).then(spawn_stdin_eof_signal);
    let mut stdout = tokio::io::stdout();
    serve_host_with_config(
        config,
        paths,
        runtime_dir,
        remove_runtime_dir,
        candidate_cwd,
        args.no_auto_mount,
        reify_ro,
        remote_options,
        &mut stdout,
        wait_for_stdin_eof(eof_rx),
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "Headless host serve entrypoint accepts explicit configuration and testable IO hooks"
)]
pub(crate) async fn serve_host_with_config<W, E>(
    config: HostBootConfig,
    paths: HostEndpointPaths,
    runtime_dir: PathBuf,
    remove_runtime_dir: bool,
    candidate_cwd: Option<PathBuf>,
    no_auto_mount: bool,
    reify_ro: Option<PathBuf>,
    remote_options: Option<(
        alan_os_host::remote_iroh::RemoteHostStore,
        alan_os_host::remote_iroh::IrohTransportConfig,
    )>,
    readiness_out: &mut W,
    eof_signal: E,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
    E: Future<Output = ()>,
{
    let trust_posture = config.trust_posture().as_str();
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .context("listen for Alan host serve interrupt")?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("listen for Alan host serve termination")?;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("listen for Alan host serve hangup")?;

    let mut host = AlanOsHost::boot(config, paths.clone()).await?;
    let remote_info = if let Some((remote_store, remote_cfg)) = remote_options {
        Some(
            host.enable_remote_reachability(remote_store, remote_cfg)
                .await?,
        )
    } else {
        None
    };
    let status = host.status().clone();
    let root_pid = host.root_pid().as_u64();

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let mut server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let setup_result: Result<(Option<alan_os_host::ReifiedMountHandle>, Option<String>)> = async {
        let attachment = LocalAttachment::new(paths.clone()).connect().await?;
        if !no_auto_mount
            && let Some(candidate) = candidate_cwd.as_deref()
            && should_auto_mount_cwd(candidate)
        {
            auto_mount_cwd(&paths, status.boot_id, candidate, attachment.root.clone()).await;
        }
        mount_reified_ro_if_requested(reify_ro, attachment.root).await
    }
    .await;

    let (mut reified_handle, reified_mount_path) = match setup_result {
        Ok(pair) => pair,
        Err(error) => {
            let _ = shutdown_tx.send(());
            let _ = server.await;
            drain_in_flight_auth_refreshes().await;
            cleanup_temp_runtime_dir(&runtime_dir, remove_runtime_dir);
            return Err(error);
        }
    };

    let ready = InstanceReadyEvent {
        event_type: "instance_ready",
        boot_id: status.boot_id,
        pid: status.pid,
        runtime_dir: runtime_dir.display().to_string(),
        socket: status.socket.display().to_string(),
        root_pid,
        trust_posture,
        reified_mount: reified_mount_path,
        remote_node_id: remote_info.as_ref().map(|info| info.node_id.clone()),
        sleep_assertion: remote_info
            .as_ref()
            .map(|info| info.sleep_assertion.clone()),
    };
    let mut line = escape_json_line_separators(
        serde_json::to_string(&ready).context("serialize instance_ready event")?,
    );
    line.push('\n');
    if let Err(error) = async {
        readiness_out.write_all(line.as_bytes()).await?;
        readiness_out.flush().await
    }
    .await
    {
        let _ = unmount_reified_handle(&mut reified_handle).await;
        let _ = shutdown_tx.send(());
        let _ = server.await;
        drain_in_flight_auth_refreshes().await;
        cleanup_temp_runtime_dir(&runtime_dir, remove_runtime_dir);
        return Err(error).context("write instance_ready line to stdout");
    }

    tokio::pin!(eof_signal);
    let mut early_server_result: Option<Result<()>> = None;
    tokio::select! {
        _ = &mut eof_signal => {}
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
        _ = hangup.recv() => {}
        joined = &mut server => {
            early_server_result = Some(
                joined.context("Alan OS host serve task panicked")?
            );
        }
    }

    // Unmount reified NFS before stopping AlanOsHost so kernel unmount RPCs see a live server.
    let unmount_result = unmount_reified_handle(&mut reified_handle).await;
    let _ = shutdown_tx.send(());
    let server_result = match early_server_result {
        Some(res) => res,
        None => server.await.context("Alan OS host serve task failed")?,
    };
    drain_in_flight_auth_refreshes().await;
    cleanup_temp_runtime_dir(&runtime_dir, remove_runtime_dir);

    unmount_result?;
    server_result?;
    Ok(())
}

async fn drain_in_flight_auth_refreshes() {
    const REFRESH_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    if !alan_auth::wait_for_in_flight_chatgpt_refreshes(REFRESH_DRAIN_TIMEOUT).await {
        tracing::warn!(
            timeout_secs = REFRESH_DRAIN_TIMEOUT.as_secs(),
            "timed out waiting for in-flight ChatGPT token refresh before host shutdown"
        );
    }
}

async fn mount_reified_ro_if_requested(
    reify_ro: Option<PathBuf>,
    root_transport: alan_ap::InProcessTransport,
) -> Result<(Option<alan_os_host::ReifiedMountHandle>, Option<String>)> {
    let Some(dir) = reify_ro else {
        return Ok((None, None));
    };
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (dir, root_transport);
        anyhow::bail!("`--reify-ro` is only supported on macOS");
    }
    #[cfg(target_os = "macos")]
    {
        let file_server: Arc<dyn alan_ap::FileServer> =
            Arc::new(TransportFileServer(root_transport));
        let handle = alan_os_host::ReifiedMountHandle::mount_at(dir, file_server).await?;
        let display = handle.mount_point().display().to_string();
        Ok((Some(handle), Some(display)))
    }
}

async fn unmount_reified_handle(
    handle: &mut Option<alan_os_host::ReifiedMountHandle>,
) -> Result<()> {
    if let Some(h) = handle.take() {
        h.unmount().await?;
    }
    Ok(())
}

fn cleanup_temp_runtime_dir(runtime_dir: &Path, remove_runtime_dir: bool) {
    if remove_runtime_dir
        && let Err(error) = std::fs::remove_dir_all(runtime_dir)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            %error,
            path = %runtime_dir.display(),
            "failed to remove temporary Alan instance runtime directory"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
    use alan_shell::Shell;

    #[test]
    fn reify_ro_validation_checks_platform_and_non_dir_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("not-a-dir");
        std::fs::write(&file, b"hello").unwrap();

        #[cfg(target_os = "macos")]
        {
            assert!(validate_reify_ro_dir(Some(file)).is_err());
            let ok_dir = tmp.path().join("mnt-ro");
            assert_eq!(
                validate_reify_ro_dir(Some(ok_dir.clone())).unwrap(),
                Some(ok_dir)
            );
        }

        #[cfg(not(target_os = "macos"))]
        {
            let err = validate_reify_ro_dir(Some(tmp.path().join("mnt-ro"))).unwrap_err();
            assert!(err.to_string().contains("macOS"));
        }
    }

    #[test]
    fn generated_runtime_dir_respects_macos_socket_limit() {
        let long = Path::new("/").join("x".repeat(120));
        let generated = generated_runtime_dir(&long).unwrap();
        assert!(HostEndpointPaths::from_runtime_dir(&generated).is_ok());
    }

    #[test]
    fn resolve_serve_runtime_dir_auto_isolates_for_app_id_and_state_dir() {
        let canonical = HostEndpointPaths::canonical().unwrap();
        let state_dir = Path::new("/tmp/embedded-app-state");

        let (app_paths, app_dir, app_remove) =
            resolve_serve_runtime_dir_with_env(false, Some("slowpage"), None, None).unwrap();
        assert!(app_remove, "--app-id must auto-isolate into a temp dir");
        assert_ne!(app_paths.root, canonical.root);
        assert_ne!(app_paths.lock, canonical.lock);
        assert!(app_paths.root.starts_with(&app_dir));

        let (state_paths, state_rt, state_remove) =
            resolve_serve_runtime_dir_with_env(false, None, Some(state_dir), None).unwrap();
        assert!(
            state_remove,
            "--state-dir must auto-isolate into a temp dir"
        );
        assert_ne!(state_paths.root, canonical.root);
        assert_ne!(state_paths.lock, canonical.lock);
        assert!(state_paths.root.starts_with(&state_rt));

        // Even when `ALAN_INSTANCE_RUNTIME_DIR` is set in ambient env, embedded app flags isolate.
        let ambient = tempfile::tempdir_in("/tmp").unwrap();
        let (app_with_env_paths, _, app_with_env_remove) = resolve_serve_runtime_dir_with_env(
            false,
            Some("cadio"),
            None,
            Some(ambient.path().as_os_str()),
        )
        .unwrap();
        assert!(app_with_env_remove);
        assert!(!app_with_env_paths.root.starts_with(ambient.path()));

        // Plain `alan host serve` without isolation flags still honors explicit env or canonical.
        let (env_paths, env_dir, env_remove) =
            resolve_serve_runtime_dir_with_env(false, None, None, Some(ambient.path().as_os_str()))
                .unwrap();
        assert!(!env_remove);
        assert_eq!(env_dir, ambient.path());
        assert!(env_paths.root.starts_with(ambient.path()));

        let (canon_paths, _, canon_remove) =
            resolve_serve_runtime_dir_with_env(false, None, None, None).unwrap();
        assert!(!canon_remove);
        assert_eq!(canon_paths.root, canonical.root);
    }

    #[test]
    fn host_serve_parses_no_stdin_eof_flag() {
        use crate::cli::dispatch::{Cli, Commands, HostAction};
        use clap::Parser;

        let default_cli = Cli::try_parse_from(["alan", "host", "serve"]).unwrap();
        assert!(matches!(
            default_cli.command,
            Some(Commands::Host {
                action: HostAction::Serve(ref args)
            }) if !args.no_stdin_eof
        ));

        let supervised_cli =
            Cli::try_parse_from(["alan", "host", "serve", "--remote", "--no-stdin-eof"]).unwrap();
        assert!(matches!(
            supervised_cli.command,
            Some(Commands::Host {
                action: HostAction::Serve(ref args)
            }) if args.remote && args.no_stdin_eof
        ));
    }

    #[tokio::test]
    async fn host_serve_emits_readiness_json_accepts_attachment_and_shuts_down_on_eof() {
        let runtime = tempfile::tempdir().unwrap();
        let runtime_dir = runtime.path().to_path_buf();
        let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir).unwrap();
        let config = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        );

        let (eof_tx, eof_rx) = tokio::sync::oneshot::channel::<()>();
        let (mut writer, mut reader) = tokio::io::duplex(4096);
        let serve_paths = paths.clone();
        let serve_runtime_dir = runtime_dir.clone();

        let task = tokio::spawn(async move {
            serve_host_with_config(
                config,
                serve_paths,
                serve_runtime_dir,
                false,
                None,
                true,
                None,
                None,
                &mut writer,
                async move {
                    let _ = eof_rx.await;
                },
            )
            .await
        });

        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            use tokio::io::AsyncReadExt;
            let n = reader.read(&mut chunk).await.unwrap();
            assert!(n > 0, "readiness stream closed before newline");
            buf.extend_from_slice(&chunk[..n]);
            if buf.contains(&b'\n') {
                break;
            }
        }
        let line = std::str::from_utf8(&buf).unwrap();
        let newline_count = line.bytes().filter(|&b| b == b'\n').count();
        assert_eq!(newline_count, 1, "expected exactly one LF line: {line:?}");
        let ready: serde_json::Value = serde_json::from_str(line.trim_end_matches('\n')).unwrap();
        assert_eq!(ready["type"], "instance_ready");
        assert_eq!(ready["pid"], std::process::id());
        assert_eq!(ready["runtime_dir"], runtime_dir.display().to_string());
        assert_eq!(ready["socket"], paths.socket.display().to_string());
        assert!(ready["root_pid"].as_u64().unwrap() > 0);
        assert_eq!(ready["trust_posture"], "governed");
        assert!(ready["reified_mount"].is_null());

        let attached = LocalAttachment::new(paths.clone()).connect().await.unwrap();
        assert_eq!(
            attached.boot_id.to_string(),
            ready["boot_id"].as_str().unwrap()
        );
        let shell = Shell::new(attached.root);
        let root_entries = shell.ls("/agent/root").await.unwrap();
        assert!(root_entries.iter().any(|entry| entry == "machine"));
        drop(shell);

        let _ = eof_tx.send(());
        task.await.unwrap().unwrap();
        assert!(!paths.socket.exists());
        assert!(!paths.status.exists());
    }
}
