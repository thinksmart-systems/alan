//! Pure-Rust JSON-RPC 2.0 stdio MCP server (`alan mcp-serve`).

mod binary_freshness;
pub(crate) mod protocol;
pub(crate) mod tools;

#[cfg(test)]
mod canonical_tests;
#[cfg(test)]
mod delegation_tests;
#[cfg(test)]
mod freshness_tests;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use alan_agent_protocol::InputClient;

use alan_agent_engine::TrustPosture;
use alan_os_host::{EmbedEventStream, HostEndpointPaths, LocalAttachment, ReifiedMountHandle};
use alan_shell::Shell;
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

use crate::cli::host::INSTANCE_RUNTIME_DIR_ENV;
use crate::cli::rpc::handler::validate_agent_target;
use crate::cli::rpc::protocol::{encode_lf_jsonl_line, split_lf_frame};
use crate::cli::rpc::{TransportFileServer, finish_line_writer, spawn_line_writer};

use binary_freshness::{BinaryFreshness, DEFAULT_STALE_IDLE_CHECK_INTERVAL, FreshnessStatus};
use protocol::{
    EventCollector, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, JSONRPC_VERSION,
    JsonRpcRequest, JsonRpcResponse, METHOD_NOT_FOUND, PARSE_ERROR, initialize_result,
    list_resources_for_instances, tool_definitions,
};
use tools::{dispatch_tool_call, read_mcp_resource};

/// Arguments for `alan mcp-serve [--attach | --isolated]`.
#[derive(Args, Debug, Clone)]
pub struct McpServeArgs {
    /// Pre-attach to an existing live Alan instance at startup.
    #[arg(long, conflicts_with = "isolated")]
    pub attach: bool,
    /// Allow `alan_start` to boot an independent isolated foreground instance instead of attaching to the canonical instance.
    #[arg(long)]
    pub isolated: bool,
    /// Explicit Alan instance runtime directory (falls back to `ALAN_INSTANCE_RUNTIME_DIR`, then canonical).
    #[arg(long, value_name = "PATH")]
    pub runtime_dir: Option<PathBuf>,
    /// Default target Agent Process path when pre-attaching with `--attach`.
    #[arg(long, value_name = "AGENT_PATH", default_value = "/agent/root")]
    pub target: String,
}

pub(crate) struct McpInstance {
    pub(crate) runtime_dir: PathBuf,
    pub(crate) owned: bool,
    supports_input_client: bool,
    pub(crate) default_target: String,
    pub(crate) boot_ceiling: Option<TrustPosture>,
    pub(crate) shell: Shell,
    pub(crate) reified_mount: StdMutex<Option<ReifiedMountHandle>>,
    pub(crate) host_shutdown: StdMutex<Option<oneshot::Sender<()>>>,
    pub(crate) host_task: StdMutex<Option<JoinHandle<Result<()>>>>,
    pub(crate) temp_runtime_dir: StdMutex<Option<PathBuf>>,
    pub(crate) grant_revisions: Vec<(String, u64)>,
    pub(crate) scoped_session: StdMutex<Option<(HostEndpointPaths, u64)>>,
    pub(crate) collectors: StdMutex<HashMap<String, Arc<EventCollector>>>,
}

impl McpInstance {
    // A live status belongs to the automation connection, never to the model.
    async fn report_progress(&self, target: &str, args: Option<&Value>) -> Result<Value> {
        let text = args
            .and_then(|args| args.get("text"))
            .and_then(Value::as_str)
            .context("progress requires args.text")?;
        anyhow::ensure!(
            !text.trim().is_empty()
                && text.chars().count() <= 240
                && !text.chars().any(char::is_control),
            "progress requires one non-empty line of at most 240 characters"
        );
        anyhow::ensure!(
            target == self.default_target,
            "progress is limited to the bound target"
        );
        let ctl = format!("{target}/machine/ctl");
        let text = text.trim();
        self.shell
            .write(&ctl, format!("progress-v1 {text}").as_bytes())
            .await
            .map_err(|err| anyhow::anyhow!("write `{ctl}` failed: {err:?}"))?;
        let activity_path = format!("{target}/machine/ui/activity");
        let bytes = self
            .shell
            .cat(&activity_path)
            .await
            .map_err(|err| anyhow::anyhow!("read `{activity_path}` failed: {err:?}"))?;
        let delegation_path = format!("{target}/machine/delegation");
        let delegation = self
            .shell
            .cat(&delegation_path)
            .await
            .map_err(|err| anyhow::anyhow!("read `{delegation_path}` failed: {err:?}"))?;
        let revision = std::str::from_utf8(&delegation)?
            .trim()
            .strip_prefix("active ")
            .context("no active delegation")?
            .parse()?;
        anyhow::ensure!(
            alan_agent_protocol::UiActivitySnapshot::external_progress(&bytes, revision).as_deref()
                == Some(text),
            "progress was not confirmed by the current Host"
        );
        Ok(json!({"ok":true,"target":target,"revision":revision}))
    }

    pub(crate) fn attach_cmd(&self) -> String {
        let is_canonical = HostEndpointPaths::canonical()
            .is_ok_and(|canonical| canonical.root == self.runtime_dir);
        let target_arg = if self.default_target == "/agent/root" {
            String::new()
        } else {
            format!(" --agent {}", self.default_target)
        };
        if is_canonical {
            format!("alan attach{target_arg}")
        } else {
            format!(
                "ALAN_INSTANCE_RUNTIME_DIR={} alan attach{target_arg}",
                self.runtime_dir.display()
            )
        }
    }

    pub(crate) fn resolve_target(&self, explicit: Option<&str>) -> Result<String> {
        validate_agent_target(explicit.unwrap_or(&self.default_target))
    }

    pub(crate) async fn ensure_collector(&self, target: &str) -> Result<Arc<EventCollector>> {
        if let Some(existing) = self
            .collectors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(target)
            .cloned()
        {
            return Ok(existing);
        }
        let stream = EmbedEventStream::open(self.shell.clone(), target.to_string()).await?;
        let created = EventCollector::start(stream);
        let mut guard = self
            .collectors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(Arc::clone(
            guard.entry(target.to_string()).or_insert(created),
        ))
    }
}

const SCOPED_STATUS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

async fn scoped_session_is_live(inst: &McpInstance, pid: u64) -> bool {
    let status_path = format!("/proc/{pid}/status");
    match tokio::time::timeout(SCOPED_STATUS_PROBE_TIMEOUT, inst.shell.cat(&status_path)).await {
        Ok(Ok(bytes)) => {
            let status = String::from_utf8_lossy(&bytes);
            let trimmed = status.trim();
            !trimmed.is_empty() && trimmed != "exited"
        }
        // Explicit aP error (NotFound or disconnected Host socket): scoped Process is gone.
        Ok(Err(_)) => false,
        // Transient timeout against a busy Host: fail-safe and defer exit to the next tick.
        Err(_) => true,
    }
}

async fn can_exit_stale_idle(
    registry: &McpRegistry,
    in_flight: &JoinSet<()>,
    stdin_buf: &[u8],
) -> bool {
    in_flight.is_empty()
        && stdin_buf.iter().all(|b| b.is_ascii_whitespace())
        && !registry.has_active_sessions().await
}

/// Registry of live owned or attached Alan instances for `alan mcp-serve`.
#[derive(Default)]
pub(crate) struct McpRegistry {
    // One registry per stdio connection. Never keep raw client-supplied text.
    client: OnceLock<Option<InputClient>>,
    instances: StdMutex<HashMap<String, Arc<McpInstance>>>,
    pub(crate) isolated: bool,
    pub(crate) default_runtime_dir: Option<PathBuf>,
    binary_freshness: BinaryFreshness,
    stale_exit_requested: AtomicBool,
}

impl McpRegistry {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_options(isolated: bool, default_runtime_dir: Option<PathBuf>) -> Self {
        Self {
            client: OnceLock::new(),
            instances: StdMutex::new(HashMap::new()),
            isolated,
            default_runtime_dir,
            binary_freshness: BinaryFreshness::from_current_exe(),
            stale_exit_requested: AtomicBool::new(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_binary_freshness(mut self, freshness: BinaryFreshness) -> Self {
        self.binary_freshness = freshness;
        self
    }

    pub(crate) fn check_binary_freshness(&self) -> FreshnessStatus {
        self.binary_freshness.check()
    }

    pub(crate) fn request_stale_exit(&self) {
        self.stale_exit_requested.store(true, Ordering::Release);
    }

    pub(crate) fn stale_exit_requested(&self) -> bool {
        self.stale_exit_requested.load(Ordering::Acquire)
    }

    pub(crate) async fn has_active_sessions(&self) -> bool {
        let instances: Vec<Arc<McpInstance>> = self
            .instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for inst in instances {
            if inst.owned
                && inst
                    .host_task
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
            {
                return true;
            }
            let scoped_pid = inst
                .scoped_session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .map(|(_, pid)| *pid);
            if let Some(pid) = scoped_pid
                && scoped_session_is_live(&inst, pid).await
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn resolve_target_paths(&self) -> Result<HostEndpointPaths> {
        if let Some(dir) = self.default_runtime_dir.as_deref() {
            return HostEndpointPaths::resolve(Some(dir));
        }
        if let Some(dir) = std::env::var_os(INSTANCE_RUNTIME_DIR_ENV).filter(|v| !v.is_empty()) {
            return HostEndpointPaths::resolve(Some(&PathBuf::from(dir)));
        }
        HostEndpointPaths::canonical()
    }

    pub(crate) fn instance_targets(&self) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = self
            .instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(id, inst)| (id.clone(), inst.default_target.clone()))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    pub(crate) fn get(&self, instance_id: &str) -> Result<Arc<McpInstance>> {
        self.instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(instance_id)
            .cloned()
            .with_context(|| format!("unknown `instance_id`: `{instance_id}`"))
    }

    pub(crate) fn error_target_for_args(&self, arguments: &Value) -> Option<String> {
        if let Some(target) = arguments.get("target").and_then(Value::as_str)
            && let Ok(valid) = validate_agent_target(target)
        {
            return Some(valid);
        }
        if let Some(path) = arguments.get("path").and_then(Value::as_str)
            && let Some(agent) = crate::cli::rpc::protocol::extract_agent_target(path)
        {
            return Some(agent);
        }
        arguments
            .get("instance_id")
            .and_then(Value::as_str)
            .and_then(|id| self.get(id).ok())
            .map(|inst| inst.default_target.clone())
    }

    pub(crate) fn resolve_for_resource(
        &self,
        host: &str,
        rest: &str,
    ) -> Result<(Arc<McpInstance>, String)> {
        let guard = self
            .instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(inst) = guard.get(host) {
            let path = if rest.is_empty() {
                "/".to_string()
            } else {
                format!("/{rest}")
            };
            return Ok((Arc::clone(inst), path));
        }
        if matches!(host, "agent" | "proc" | "mnt" | "srv") {
            let inst = if let Some(def) = guard.get("default") {
                Arc::clone(def)
            } else if guard.len() == 1
                && let Some(only) = guard.values().next()
            {
                Arc::clone(only)
            } else {
                bail!("ambiguous or missing instance for `alan://{host}/{rest}`");
            };
            let path = if rest.is_empty() {
                format!("/{host}")
            } else {
                format!("/{host}/{rest}")
            };
            return Ok((inst, path));
        }
        bail!("unknown instance in resource URI: `{host}`")
    }

    pub(crate) fn insert(&self, id: String, inst: Arc<McpInstance>) {
        self.instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, inst);
    }

    pub(crate) fn remove(&self, id: &str) -> Option<Arc<McpInstance>> {
        self.instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id)
    }

    pub(crate) async fn attach_instance(
        &self,
        instance_id: String,
        runtime_dir: PathBuf,
        default_target: &str,
        reify_ro: Option<PathBuf>,
    ) -> Result<Value> {
        let target = validate_agent_target(default_target)?;
        let paths = HostEndpointPaths::resolve(Some(&runtime_dir))?;
        if paths.probe_live_host()?.is_none() {
            bail!(
                "HOST_NOT_RUNNING: No live Alan host is running at {}. Start Alan.app or run `alan host serve` (or launch `alan mcp-serve --isolated` for an ephemeral instance).",
                paths.socket.display()
            );
        }
        let attachment = LocalAttachment::new(paths.clone())
            .connect_automation(&target)
            .await?;
        let shell = Shell::new(attachment.root.clone());
        let root_pid = resolve_root_agent_pid(&shell).await?;
        let stream = EmbedEventStream::open(shell.clone(), target.clone()).await?;
        let collector = EventCollector::start(stream);
        let reified_mount = match reify_ro {
            Some(dir) => Some(
                ReifiedMountHandle::mount_at(
                    dir,
                    Arc::new(TransportFileServer(attachment.root.clone())),
                )
                .await?,
            ),
            None => None,
        };
        let reified_str = reified_mount
            .as_ref()
            .map(|m| m.mount_point().display().to_string());
        let preflight = read_start_preflight(&shell, &target).await;
        let inst = Arc::new(McpInstance {
            runtime_dir: runtime_dir.clone(),
            owned: false,
            supports_input_client: attachment.status.supports_input_client(),
            default_target: target.clone(),
            boot_ceiling: None,
            shell,
            reified_mount: StdMutex::new(reified_mount),
            host_shutdown: StdMutex::new(None),
            host_task: StdMutex::new(None),
            temp_runtime_dir: StdMutex::new(None),
            grant_revisions: Vec::new(),
            scoped_session: StdMutex::new(None),
            collectors: StdMutex::new(HashMap::from([(target, collector)])),
        });
        let attach_cmd = inst.attach_cmd();
        self.insert(instance_id.clone(), inst);
        let mut resp = json!({
            "instance_id": instance_id,
            "boot_id": attachment.boot_id.to_string(),
            "runtime_dir": runtime_dir.display().to_string(),
            "socket": paths.socket.display().to_string(),
            "root_pid": root_pid,
            "attach_cmd": attach_cmd,
        });
        preflight.apply_to(&mut resp);
        if let Some(mount) = reified_str {
            resp["reified_mount"] = Value::String(mount);
        }
        Ok(resp)
    }

    pub(crate) async fn shutdown_all(&self) {
        let drained: Vec<Arc<McpInstance>> = self
            .instances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        for inst in drained {
            let _ = stop_instance_arc(inst).await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_instance(
        &self,
        instance_id: &str,
        runtime_dir: PathBuf,
        shell: Shell,
        boot_ceiling: Option<TrustPosture>,
    ) {
        self.insert_test_instance_with_target(
            instance_id,
            runtime_dir,
            shell,
            boot_ceiling,
            "/agent/root",
        )
        .await;
    }

    #[cfg(test)]
    pub(crate) async fn insert_test_instance_with_target(
        &self,
        instance_id: &str,
        runtime_dir: PathBuf,
        shell: Shell,
        boot_ceiling: Option<TrustPosture>,
        default_target: &str,
    ) {
        let target = validate_agent_target(default_target).unwrap();
        let stream = EmbedEventStream::open(shell.clone(), target.clone())
            .await
            .unwrap();
        let collector = EventCollector::start(stream);
        self.insert(
            instance_id.to_string(),
            Arc::new(McpInstance {
                runtime_dir,
                owned: false,
                supports_input_client: true,
                default_target: target.clone(),
                boot_ceiling,
                shell,
                reified_mount: StdMutex::new(None),
                host_shutdown: StdMutex::new(None),
                host_task: StdMutex::new(None),
                temp_runtime_dir: StdMutex::new(None),
                grant_revisions: Vec::new(),
                scoped_session: StdMutex::new(None),
                collectors: StdMutex::new(HashMap::from([(target, collector)])),
            }),
        );
    }
}

/// Truthful pre-flight summary returned by `alan_start` from live `aP` state.
pub(crate) struct StartPreflight {
    pub(crate) delegation_state: &'static str,
    pub(crate) mount_count: usize,
    pub(crate) grants: Vec<Value>,
}

impl StartPreflight {
    pub(crate) fn apply_to(self, out: &mut Value) {
        out["delegation_state"] = json!(self.delegation_state);
        out["mount_count"] = json!(self.mount_count);
        out["grants"] = Value::Array(self.grants);
    }
}

/// Inspect delegation status and active non-secret Host Mount scope for `target` over `aP`.
/// Never exposes raw Host OS paths or secret material.
pub(crate) async fn read_start_preflight(shell: &Shell, target: &str) -> StartPreflight {
    let ctl_writable = shell
        .stat(&format!("{target}/machine/ctl"))
        .await
        .is_ok_and(|stat| stat.writable);
    let delegation_raw = shell
        .cat(&format!("{target}/machine/delegation"))
        .await
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let delegation_state = match (
        delegation_raw
            .as_deref()
            .and_then(|text| text.split_whitespace().next()),
        ctl_writable,
    ) {
        (Some("waiting"), false) => "waiting",
        (Some("held"), false) => "held",
        (Some("active"), true) => "active",
        (_, true) => "owner",
        _ => "read_only",
    };

    let mut ns_mounts = std::collections::BTreeMap::new();
    if let Ok(bytes) = shell.cat(&format!("{target}/namespace")).await
        && let Ok(text) = String::from_utf8(bytes)
    {
        for line in text.lines() {
            if let Some((path, access)) = line.trim().rsplit_once(' ') {
                ns_mounts.insert(path.to_string(), access.to_string());
            }
        }
    }

    let mut grants = Vec::new();
    if let Ok(grant_ids) = shell
        .ls_bounded("/mnt/host-mount/grants", 256, 64 * 1024)
        .await
    {
        for grant_id in grant_ids {
            let record_path = format!("/mnt/host-mount/grants/{grant_id}/record");
            let Ok(bytes) = shell.cat(&record_path).await else {
                continue;
            };
            let Ok(record) =
                serde_json::from_slice::<alan_service_manager::HostMountGrantRecord>(&bytes)
            else {
                continue;
            };
            if !record.active {
                continue;
            }
            let Some(eff_access) = ns_mounts.get(&record.namespace_path) else {
                continue;
            };
            let access = if eff_access == "rw" {
                "read_write"
            } else {
                "read_only"
            };
            grants.push(json!({
                "id": record.id,
                "namespace_path": record.namespace_path,
                "access": access,
            }));
        }
    }
    let mount_count = grants.len();
    StartPreflight {
        delegation_state,
        mount_count,
        grants,
    }
}

/// Resolve the Root Agent Process `alan9` PID from the mounted `/agent` namespace.
async fn resolve_root_agent_pid(shell: &Shell) -> Result<u64> {
    let root_stat = shell
        .stat("/agent/root")
        .await
        .map_err(|code| anyhow::anyhow!("stat `/agent/root` failed: {code:?}"))?;
    let entries = shell
        .ls("/agent")
        .await
        .map_err(|code| anyhow::anyhow!("list `/agent` failed: {code:?}"))?;
    for entry in entries {
        if entry == "root" {
            continue;
        }
        let Ok(pid) = entry.parse::<u64>() else {
            continue;
        };
        if let Ok(stat) = shell.stat(&format!("/agent/{entry}")).await
            && stat.qid.path == root_stat.qid.path
        {
            return Ok(pid);
        }
    }
    bail!("could not resolve Root Agent Process PID from `/agent`")
}

pub(crate) async fn stop_instance_arc(inst: Arc<McpInstance>) -> Result<()> {
    let collectors: Vec<Arc<EventCollector>> = {
        let mut guard = inst
            .collectors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain().map(|(_, c)| c).collect()
    };
    for c in collectors {
        c.stop().await;
    }
    let reified = inst
        .reified_mount
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(handle) = reified {
        handle.unmount().await?;
    }
    let scoped = inst
        .scoped_session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some((paths, pid)) = scoped {
        let _ = alan_os_host::HostCommandPlane::new(paths)
            .close_session(pid)
            .await;
    }
    if inst.owned {
        let tx = inst
            .host_shutdown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        let task = inst
            .host_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(task) = task {
            task.await.context("Alan OS host task failed")??;
        }
        let dir = inst
            .temp_runtime_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(dir) = dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    Ok(())
}

/// Run the stdio JSON-RPC 2.0 MCP server (`alan mcp-serve`).
pub async fn run_mcp_serve(args: McpServeArgs) -> Result<()> {
    let registry = Arc::new(McpRegistry::with_options(
        args.isolated,
        args.runtime_dir.clone(),
    ));
    if args.attach {
        let paths = registry.resolve_target_paths()?;
        let runtime_dir = args
            .runtime_dir
            .clone()
            .or_else(|| {
                std::env::var_os(INSTANCE_RUNTIME_DIR_ENV)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| paths.root.clone());
        registry
            .attach_instance("default".to_string(), runtime_dir, &args.target, None)
            .await?;
    }
    let (signal_tx, signal_rx) = oneshot::channel();
    crate::cli::rpc::spawn_signal_listener(signal_tx)?;
    run_mcp_with_io(
        registry,
        crate::cli::rpc::spawn_stdin_reader(),
        tokio::io::stdout(),
        signal_rx,
    )
    .await
}

/// Core testable MCP JSON-RPC 2.0 loop over arbitrary async byte streams.
pub(crate) async fn run_mcp_with_io<R, W>(
    registry: Arc<McpRegistry>,
    reader: R,
    writer: W,
    shutdown_rx: oneshot::Receiver<()>,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    run_mcp_with_io_and_idle_check_interval(
        registry,
        reader,
        writer,
        shutdown_rx,
        DEFAULT_STALE_IDLE_CHECK_INTERVAL,
    )
    .await
}

pub(crate) async fn run_mcp_with_io_and_idle_check_interval<R, W>(
    registry: Arc<McpRegistry>,
    mut reader: R,
    writer: W,
    mut shutdown_rx: oneshot::Receiver<()>,
    idle_check_interval: Duration,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (write_tx, writer_task) = spawn_line_writer(writer);

    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let mut in_flight = JoinSet::new();
    let mut stdin_buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut signaled = false;
    let mut freshness_tick = tokio::time::interval(idle_check_interval);
    freshness_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Wait one full interval before the first periodic idle check.
    freshness_tick.tick().await;
    let loop_result: Result<()> = loop {
        while let Some(frame) = split_lf_frame(&mut stdin_buf) {
            if frame.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            spawn_jsonrpc_frame(&registry, &write_tx, &mut in_flight, &frame, &cancel_rx);
        }
        if registry.stale_exit_requested()
            && can_exit_stale_idle(&registry, &in_flight, &stdin_buf).await
        {
            tracing::info!("exiting idle alan mcp-serve process after stale-binary detection");
            break Ok(());
        }
        tokio::select! {
            _ = &mut shutdown_rx => {
                signaled = true;
                break Ok(());
            }
            Some(_) = in_flight.join_next(), if !in_flight.is_empty() => {}
            _ = freshness_tick.tick() => {
                if let FreshnessStatus::Stale { reason } = registry.check_binary_freshness() {
                    registry.request_stale_exit();
                    if can_exit_stale_idle(&registry, &in_flight, &stdin_buf).await {
                        tracing::info!(
                            %reason,
                            "alan mcp-serve detected stale executable while idle; exiting cleanly"
                        );
                        break Ok(());
                    }
                    tracing::debug!(
                        %reason,
                        "alan mcp-serve detected stale executable while active; deferring exit until idle"
                    );
                }
            }
            read_res = reader.read(&mut chunk) => match read_res {
                Ok(0) => {
                    if !stdin_buf.is_empty() && !stdin_buf.iter().all(|b| b.is_ascii_whitespace()) {
                        if stdin_buf.last() == Some(&b'\r') { stdin_buf.pop(); }
                        spawn_jsonrpc_frame(&registry, &write_tx, &mut in_flight, &stdin_buf, &cancel_rx);
                    }
                    break Ok(());
                }
                Ok(n) => stdin_buf.extend_from_slice(&chunk[..n]),
                Err(err) => break Err(err).context("read mcp-serve stdin"),
            }
        }
    };
    let _ = cancel_tx.send(true);
    if signaled {
        in_flight.abort_all();
        while in_flight.join_next().await.is_some() {}
    } else {
        let drain = async { while in_flight.join_next().await.is_some() {} };
        if tokio::time::timeout(std::time::Duration::from_secs(2), drain)
            .await
            .is_err()
        {
            in_flight.abort_all();
            while in_flight.join_next().await.is_some() {}
        }
    }
    registry.shutdown_all().await;
    finish_line_writer(write_tx, writer_task, signaled, "mcp-serve").await?;
    loop_result
}

fn spawn_jsonrpc_frame(
    registry: &Arc<McpRegistry>,
    write_tx: &mpsc::Sender<Vec<u8>>,
    in_flight: &mut JoinSet<()>,
    raw: &[u8],
    cancel_rx: &tokio::sync::watch::Receiver<bool>,
) {
    let (reg, tx, owned_raw, cancel) = (
        Arc::clone(registry),
        write_tx.clone(),
        raw.to_vec(),
        cancel_rx.clone(),
    );
    in_flight.spawn(async move {
        if let Some(resp) = handle_jsonrpc_bytes(&reg, &owned_raw, cancel).await
            && let Ok(line) = encode_lf_jsonl_line(&resp)
        {
            let _ = tx.send(line).await;
        }
    });
}

async fn handle_jsonrpc_bytes(
    registry: &McpRegistry,
    raw: &[u8],
    cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> Option<JsonRpcResponse> {
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text,
        Err(err) => {
            return Some(JsonRpcResponse::err(
                Value::Null,
                PARSE_ERROR,
                format!("invalid UTF-8: {err}"),
            ));
        }
    };
    let req: JsonRpcRequest = match serde_json::from_str(text) {
        Ok(req) => req,
        Err(err) => {
            return Some(JsonRpcResponse::err(
                Value::Null,
                PARSE_ERROR,
                format!("parse error: {err}"),
            ));
        }
    };
    let Some(id) = req.id else {
        if req.method != "notifications/initialized" && !req.method.starts_with("notifications/") {
            eprintln!(
                "alan mcp-serve: ignoring unknown notification `{}`",
                req.method
            );
        }
        return None;
    };
    if req.jsonrpc != JSONRPC_VERSION {
        return Some(JsonRpcResponse::err(
            id,
            INVALID_REQUEST,
            format!("unsupported jsonrpc version `{}`", req.jsonrpc),
        ));
    }
    let params = req.params.unwrap_or_else(|| json!({}));
    Some(match req.method.as_str() {
        "initialize" => {
            registry.client.get_or_init(|| {
                let name = params["clientInfo"]["name"].as_str()?;
                match name.trim().to_ascii_lowercase().as_str() {
                    "codex" | "codex-mcp-client" => Some(InputClient::Codex),
                    "antigravity" | "antigravity-client" => Some(InputClient::Antigravity),
                    "claude-code" => Some(InputClient::ClaudeCode),
                    _ => None,
                }
            });
            JsonRpcResponse::ok(id, initialize_result())
        }
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, tool_definitions()),
        "tools/call" => handle_tools_call(registry, id, params, cancel_rx).await,
        "resources/list" => JsonRpcResponse::ok(
            id,
            json!({ "resources": list_resources_for_instances(&registry.instance_targets()) }),
        ),
        "resources/read" => handle_resources_read(registry, id, params).await,
        other => JsonRpcResponse::err(id, METHOD_NOT_FOUND, format!("method not found: `{other}`")),
    })
}

#[derive(Deserialize)]
struct ToolsCallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

async fn handle_tools_call(
    registry: &McpRegistry,
    id: Value,
    params: Value,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> JsonRpcResponse {
    let parsed: ToolsCallParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse::err(id, INVALID_PARAMS, format!("invalid params: {err}"));
        }
    };
    JsonRpcResponse::ok(
        id,
        dispatch_tool_call(
            registry,
            &parsed.name,
            parsed.arguments.unwrap_or_else(|| json!({})),
            cancel_rx,
        )
        .await,
    )
}

#[derive(Deserialize)]
struct ResourcesReadParams {
    uri: String,
}

async fn handle_resources_read(
    registry: &McpRegistry,
    id: Value,
    params: Value,
) -> JsonRpcResponse {
    let parsed: ResourcesReadParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse::err(id, INVALID_PARAMS, format!("invalid params: {err}"));
        }
    };
    match read_mcp_resource(registry, &parsed.uri).await {
        Ok((mime, text)) => JsonRpcResponse::ok(
            id,
            json!({ "contents": [{ "uri": parsed.uri, "mimeType": mime, "text": text }] }),
        ),
        Err(err) => JsonRpcResponse::err(id, INTERNAL_ERROR, format!("{err:#}")),
    }
}
