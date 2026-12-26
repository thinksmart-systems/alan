//! Lifecycle-bound `alan host serve` launcher ([`AlanRuntime`]) and thin `aP`
//! client ([`AlanAppClient`]) for vertical Alan Apps.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{FileServer, ImportedFileServer};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, ChildStdin, Command};
use uuid::Uuid;

use crate::ap_client::ApClient;
use crate::discovery::discover_alan_binary;
use crate::events::AppEventStream;
use crate::export::{
    ExportServerHandle, serve_fileserver_unix, validate_socket_path_len, verify_same_uid,
};

const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const USER_INPUT_MAGIC: &str = "alan-input-v1\n";

/// Access mode for an external app-exported `FileServer` mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountAccess {
    ReadOnly,
    ReadWrite,
}

impl MountAccess {
    /// CLI suffix used by `alan host serve --mount`.
    pub fn as_cli_suffix(self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }
}

/// Specification for mounting an app-exported Unix socket into `alan host serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMountSpec {
    pub namespace_path: String,
    pub socket_path: PathBuf,
    pub access: MountAccess,
}

impl ExternalMountSpec {
    /// Format as `<NS_PATH>=<UNIX_SOCK>:<ro|rw>` for `alan host serve --mount`.
    pub fn to_cli_arg(&self) -> String {
        format!(
            "{}={}:{}",
            self.namespace_path,
            self.socket_path.display(),
            self.access.as_cli_suffix()
        )
    }
}

/// Configuration for spawning a lifecycle-bound `alan host serve` child process.
#[derive(Debug, Clone)]
pub struct AlanRuntimeConfig {
    /// Isolated per-app identifier (`<System Store>/apps/<app_id>/`).
    pub app_id: Option<String>,
    /// Explicit isolated app state directory (overrides `app_id` path if set).
    pub state_dir: Option<PathBuf>,
    /// Optional Agent Definition directory (`--definition <DIR>`).
    pub definition_dir: Option<PathBuf>,
    /// Optional initial project directory (`--cwd <PATH>`).
    pub cwd: Option<PathBuf>,
    /// Suppress implicit launch-cwd host mounting (defaults to `true` for vertical apps).
    pub no_auto_mount: bool,
    /// Run with ephemeral rollout isolation (`--ephemeral`).
    pub ephemeral: bool,
    /// App-exported `aP` Unix sockets to mount into `/mnt/<name>`.
    pub mounts: Vec<ExternalMountSpec>,
    /// Explicit path override for the `alan` binary.
    pub explicit_alan_bin: Option<PathBuf>,
    /// Bundled fallback path (e.g. `Contents/Resources/bin/alan`).
    pub bundled_alan_bin: Option<PathBuf>,
    /// Extra CLI arguments appended to `alan host serve`.
    pub extra_args: Vec<String>,
    /// Maximum time to wait for `instance_ready` on stdout.
    pub startup_timeout: Duration,
}

impl Default for AlanRuntimeConfig {
    fn default() -> Self {
        Self {
            app_id: None,
            state_dir: None,
            definition_dir: None,
            cwd: None,
            no_auto_mount: true,
            ephemeral: false,
            mounts: Vec::new(),
            explicit_alan_bin: None,
            bundled_alan_bin: None,
            extra_args: Vec::new(),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
        }
    }
}

impl AlanRuntimeConfig {
    /// Create a vertical-app runtime config with isolated app state under
    /// `<System Store>/apps/<app_id>/` and shared global credentials.
    pub fn for_app(app_id: impl Into<String>) -> Self {
        Self {
            app_id: Some(app_id.into()),
            ..Self::default()
        }
    }

    /// Set an explicit isolated state directory (`--state-dir`).
    pub fn with_state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.state_dir = Some(dir.into());
        self
    }

    /// Set an explicit Agent Definition directory (`--definition`).
    pub fn with_definition_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.definition_dir = Some(dir.into());
        self
    }

    /// Set an explicit `--cwd` path.
    pub fn with_cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Toggle `--ephemeral`.
    pub fn with_ephemeral(mut self, ephemeral: bool) -> Self {
        self.ephemeral = ephemeral;
        self
    }

    /// Add an external app-exported `aP` socket mount (`--mount`).
    pub fn with_mount(
        mut self,
        namespace_path: impl Into<String>,
        socket_path: impl Into<PathBuf>,
        access: MountAccess,
    ) -> Self {
        self.mounts.push(ExternalMountSpec {
            namespace_path: namespace_path.into(),
            socket_path: socket_path.into(),
            access,
        });
        self
    }

    /// Set an explicit `alan` executable path.
    pub fn with_explicit_alan(mut self, path: impl Into<PathBuf>) -> Self {
        self.explicit_alan_bin = Some(path.into());
        self
    }

    /// Set a bundled fallback `alan` executable path (e.g. `Contents/Resources/bin/alan`).
    pub fn with_bundled_alan(mut self, path: impl Into<PathBuf>) -> Self {
        self.bundled_alan_bin = Some(path.into());
        self
    }

    /// Build the CLI arguments passed to `alan host serve`.
    pub fn to_cli_args(&self) -> Vec<String> {
        let mut args = vec![
            "host".to_string(),
            "serve".to_string(),
            "--isolated".to_string(),
        ];
        if let Some(app_id) = &self.app_id {
            args.push("--app-id".to_string());
            args.push(app_id.clone());
        }
        if let Some(state_dir) = &self.state_dir {
            args.push("--state-dir".to_string());
            args.push(state_dir.display().to_string());
        }
        if let Some(definition_dir) = &self.definition_dir {
            args.push("--definition".to_string());
            args.push(definition_dir.display().to_string());
        }
        if let Some(cwd) = &self.cwd {
            args.push("--cwd".to_string());
            args.push(cwd.display().to_string());
        }
        if self.no_auto_mount {
            args.push("--no-auto-mount".to_string());
        }
        if self.ephemeral {
            args.push("--ephemeral".to_string());
        }
        for mount in &self.mounts {
            args.push("--mount".to_string());
            args.push(mount.to_cli_arg());
        }
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

/// Readiness JSON object emitted on stdout by `alan host serve`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct InstanceReadyInfo {
    pub boot_id: Uuid,
    pub pid: u32,
    pub runtime_dir: PathBuf,
    pub socket: PathBuf,
    pub root_pid: u64,
    pub trust_posture: String,
    #[serde(default)]
    pub reified_mount: Option<PathBuf>,
}

/// Lifecycle-bound handle owning a foreground `alan host serve` child process
/// and an attached [`AlanAppClient`] over `aP`.
pub struct AlanRuntime {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    ready: InstanceReadyInfo,
    client: AlanAppClient,
    owned_exports: Vec<ExportServerHandle>,
    owned_export_dir: Option<PathBuf>,
}

impl AlanRuntime {
    /// Discover `alan`, spawn `alan host serve`, wait for `instance_ready`, and
    /// attach over `namespace.ap.sock` (`AgentActorView::Client`).
    pub async fn spawn(config: AlanRuntimeConfig) -> Result<Self> {
        Self::spawn_inner(config, Vec::new(), None).await
    }

    /// Convenience helper: export `server` on a private local Unix socket, mount
    /// it at `namespace_path`, and spawn `alan host serve`.
    pub async fn spawn_with_server(
        mut config: AlanRuntimeConfig,
        namespace_path: impl Into<String>,
        server: Arc<dyn FileServer>,
        access: MountAccess,
    ) -> Result<Self> {
        let (sock_dir, sock_path) = allocate_short_socket_path()?;
        let export = serve_fileserver_unix(&sock_path, server).await?;
        config.mounts.push(ExternalMountSpec {
            namespace_path: namespace_path.into(),
            socket_path: sock_path,
            access,
        });
        Self::spawn_inner(config, vec![export], Some(sock_dir)).await
    }

    async fn spawn_inner(
        config: AlanRuntimeConfig,
        owned_exports: Vec<ExportServerHandle>,
        owned_export_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let binary = discover_alan_binary(
            config.explicit_alan_bin.as_deref(),
            config.bundled_alan_bin.as_deref(),
        )?;
        let args = config.to_cli_args();

        let mut cmd = Command::new(&binary.path);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn `{}` host serve", binary.path.display()))?;
        let stdin = child
            .stdin
            .take()
            .context("capture stdin pipe for `alan host serve`")?;
        let stdout = child
            .stdout
            .take()
            .context("capture stdout pipe for `alan host serve`")?;

        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let startup_res: Result<(InstanceReadyInfo, AlanAppClient)> = async {
            let read_res =
                tokio::time::timeout(config.startup_timeout, reader.read_line(&mut line))
                    .await
                    .context("timed out waiting for `alan host serve` readiness JSON")?;
            let n = read_res.context("read `alan host serve` readiness line")?;
            if n == 0 {
                bail!("`alan host serve` exited before emitting instance_ready");
            }
            let ready: InstanceReadyInfo = serde_json::from_str(line.trim_end_matches('\n'))
                .with_context(|| format!("parse instance_ready JSON: `{}`", line.trim()))?;
            let client = AlanAppClient::connect_socket(&ready.socket, "/agent/root").await?;
            Ok((ready, client))
        }
        .await;

        let (ready, client) = match startup_res {
            Ok(pair) => pair,
            Err(err) => {
                drop(stdin);
                let _ = child.kill().await;
                let _ = child.wait().await;
                for export in owned_exports {
                    let _ = export.shutdown().await;
                }
                if let Some(dir) = owned_export_dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                return Err(err);
            }
        };

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            ready,
            client,
            owned_exports,
            owned_export_dir,
        })
    }

    /// Readiness metadata reported by `alan host serve`.
    pub fn ready_info(&self) -> &InstanceReadyInfo {
        &self.ready
    }

    /// Thin `aP` client targeting `/agent/root`.
    pub fn client(&self) -> AlanAppClient {
        self.client.clone()
    }

    /// Thin `aP` client targeting a specific agent path (e.g. `/agent/12`).
    pub fn agent(&self, agent_path: impl Into<String>) -> AlanAppClient {
        AlanAppClient {
            ap: self.client.ap.clone(),
            agent_path: agent_path.into(),
        }
    }

    /// Direct `aP` client bound to the instance namespace.
    pub fn ap(&self) -> &ApClient {
        &self.client.ap
    }

    /// Gracefully shut down `alan host serve` by closing its stdin pipe, waiting
    /// for clean checkpoint & exit, and shutting down any owned exported servers.
    pub async fn shutdown(mut self) -> Result<()> {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take()
            && tokio::time::timeout(DEFAULT_SHUTDOWN_TIMEOUT, child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        for export in self.owned_exports.drain(..) {
            let _ = export.shutdown().await;
        }
        if let Some(dir) = self.owned_export_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }
}

impl Drop for AlanRuntime {
    fn drop(&mut self) {
        // Close stdin first so `alan host serve` enters graceful checkpoint & shutdown.
        drop(self.stdin.take());
        let child = self.child.take();
        let owned_exports = std::mem::take(&mut self.owned_exports);
        let owned_export_dir = self.owned_export_dir.take();

        if let Some(mut child) = child {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if tokio::time::timeout(DEFAULT_SHUTDOWN_TIMEOUT, child.wait())
                        .await
                        .is_err()
                    {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                    }
                    for export in owned_exports {
                        let _ = export.shutdown().await;
                    }
                    if let Some(dir) = owned_export_dir {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                });
                return;
            }
            let _ = child.start_kill();
        }
        drop(owned_exports);
        if let Some(dir) = owned_export_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Thin non-owning `aP` client bound to one Agent Process (`/agent/root` or
/// `/agent/<pid>`) under `AgentActorView::Client`.
#[derive(Clone)]
pub struct AlanAppClient {
    ap: ApClient,
    agent_path: String,
}

#[derive(Serialize)]
struct LocalAttachClientRequest {
    op: &'static str,
}

#[derive(Serialize)]
struct WireUserInputRecord {
    version: u8,
    submission_id: String,
    intent: &'static str,
    mode: &'static str,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_schema: Option<serde_json::Value>,
}

impl AlanAppClient {
    /// Attach as a non-owning `AgentActorView::Client` to a live `alan host serve`
    /// `namespace.ap.sock` Unix socket.
    pub async fn connect_socket(
        socket_path: impl AsRef<Path>,
        agent_path: impl Into<String>,
    ) -> Result<Self> {
        let socket_path = socket_path.as_ref();
        let mut stream = UnixStream::connect(socket_path)
            .await
            .with_context(|| format!("connect to Alan socket {}", socket_path.display()))?;
        verify_same_uid(&stream)?;

        let handshake = serde_json::to_vec(&LocalAttachClientRequest {
            op: "attach_client",
        })?;
        stream.write_u32(handshake.len() as u32).await?;
        stream.write_all(&handshake).await?;
        stream.flush().await?;

        let (read, write) = stream.into_split();
        let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
        let ap = ApClient::new(imported);
        Ok(Self {
            ap,
            agent_path: agent_path.into(),
        })
    }

    /// Wrap an existing [`ApClient`] (useful for in-memory or custom transports).
    pub fn from_ap_client(ap: ApClient, agent_path: impl Into<String>) -> Self {
        Self {
            ap,
            agent_path: agent_path.into(),
        }
    }

    /// Target agent path (e.g. `/agent/root`).
    pub fn agent_path(&self) -> &str {
        &self.agent_path
    }

    /// Underlying [`ApClient`].
    pub fn ap(&self) -> &ApClient {
        &self.ap
    }

    /// Submit a plain-text `follow_up` turn to `io/input` and return its `submission_id`.
    pub async fn submit_text(&self, text: impl Into<String>) -> Result<String> {
        self.submit_wire_input("agent", "follow_up", text.into(), None)
            .await
    }

    /// Submit a `follow_up` turn constrained by a JSON Schema (`response_schema`).
    pub async fn submit_text_with_schema(
        &self,
        text: impl Into<String>,
        response_schema: serde_json::Value,
    ) -> Result<String> {
        self.submit_wire_input("agent", "follow_up", text.into(), Some(response_schema))
            .await
    }

    /// Submit a `steer` message to redirect an active turn.
    pub async fn submit_steer(&self, text: impl Into<String>) -> Result<String> {
        self.submit_wire_input("agent", "steer", text.into(), None)
            .await
    }

    async fn submit_wire_input(
        &self,
        intent: &'static str,
        mode: &'static str,
        body: String,
        response_schema: Option<serde_json::Value>,
    ) -> Result<String> {
        ensure!(!body.trim().is_empty(), "submitted input body is empty");
        let submission_id = Uuid::new_v4().to_string();
        let record = WireUserInputRecord {
            version: 1,
            submission_id: submission_id.clone(),
            intent,
            mode,
            body,
            response_schema,
        };
        let mut payload = USER_INPUT_MAGIC.as_bytes().to_vec();
        payload.extend(serde_json::to_vec(&record)?);
        let path = format!("{}/io/input", self.agent_path);
        self.ap.write_file(&path, &payload).await?;
        Ok(submission_id)
    }

    /// Write a raw control command to `machine/ctl`.
    pub async fn write_ctl(&self, command: &str) -> Result<()> {
        let path = format!("{}/machine/ctl", self.agent_path);
        self.ap.write_file(&path, command.as_bytes()).await
    }

    /// Write a `ctl-v1` correlated control command to `machine/ctl`.
    pub async fn write_ctl_correlated(&self, id: &str, command: &str) -> Result<()> {
        let envelope = serde_json::to_string(&serde_json::json!({
            "id": id,
            "command": command,
        }))?;
        self.write_ctl(&format!("ctl-v1 {envelope}")).await
    }

    /// Issue an interrupt to `machine/ctl`.
    pub async fn interrupt(&self, submission_id: Option<&str>) -> Result<()> {
        match submission_id {
            Some(id) => self.write_ctl(&format!("queue-v1 interrupt {id}")).await,
            None => self.write_ctl("interrupt").await,
        }
    }

    /// Write a response to a pending yield request under `requests/<request_id>/response`.
    pub async fn respond_request(&self, request_id: &str, response: &str) -> Result<()> {
        let path = format!("{}/requests/{request_id}/response", self.agent_path);
        self.ap.write_file(&path, response.as_bytes()).await
    }

    /// Open a streaming [`AppEventStream`] for this agent.
    pub async fn event_stream(&self) -> Result<AppEventStream> {
        AppEventStream::open(self.ap.clone(), self.agent_path.clone()).await
    }

    /// Read a namespace file (absolute path or relative to [`Self::agent_path`]).
    pub async fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        self.ap.read_file(&self.resolve_path(path)).await
    }

    /// Write a namespace file (absolute path or relative to [`Self::agent_path`]).
    pub async fn write_file(&self, path: &str, data: &[u8]) -> Result<()> {
        self.ap.write_file(&self.resolve_path(path), data).await
    }

    /// List entries in a namespace directory (absolute path or relative to [`Self::agent_path`]).
    pub async fn list_dir(&self, path: &str) -> Result<Vec<String>> {
        self.ap.list_dir(&self.resolve_path(path)).await
    }

    fn resolve_path(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.to_string()
        } else {
            let trimmed = path.trim_start_matches("./");
            if trimmed.is_empty() {
                self.agent_path.clone()
            } else {
                format!("{}/{trimmed}", self.agent_path)
            }
        }
    }
}

fn allocate_short_socket_path() -> Result<(PathBuf, PathBuf)> {
    let dir_name = format!("alan-app-{}", Uuid::new_v4().simple());
    let candidate_dir = std::env::temp_dir().join(&dir_name);
    let candidate_sock = candidate_dir.join("app.ap.sock");
    if validate_socket_path_len(&candidate_sock).is_ok() {
        return Ok((candidate_dir, candidate_sock));
    }
    let fallback_dir = PathBuf::from("/tmp").join(&dir_name);
    let fallback_sock = fallback_dir.join("app.ap.sock");
    validate_socket_path_len(&fallback_sock)?;
    Ok((fallback_dir, fallback_sock))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_config_builds_expected_host_serve_cli_args() {
        let cfg = AlanRuntimeConfig::for_app("m3")
            .with_state_dir("/tmp/m3-state")
            .with_definition_dir("/tmp/m3-def")
            .with_mount("/mnt/m3", "/tmp/m3.ap.sock", MountAccess::ReadWrite)
            .with_ephemeral(true);

        let args = cfg.to_cli_args();
        assert_eq!(
            args,
            vec![
                "host",
                "serve",
                "--isolated",
                "--app-id",
                "m3",
                "--state-dir",
                "/tmp/m3-state",
                "--definition",
                "/tmp/m3-def",
                "--no-auto-mount",
                "--ephemeral",
                "--mount",
                "/mnt/m3=/tmp/m3.ap.sock:rw",
            ]
        );
    }

    #[test]
    fn runtime_config_always_passes_isolated_even_without_app_id() {
        let args = AlanRuntimeConfig::default().to_cli_args();
        assert_eq!(args, vec!["host", "serve", "--isolated", "--no-auto-mount"]);
    }
}
