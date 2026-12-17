//! Dual-tier Unix domain socket IPC server for `Alan.app` (`apps/alan-gui`).
//!
//! - **Channel A** (`control.sock` + `app.json`): host-trusted `nsh-agent/0.3` automation
//!   plane with `0o700` parent dir, `0o600` socket/manifest permissions, same-UID peer
//!   verification (`getpeereid` / `SO_PEERCRED`), live-PID/non-socket checks, `(dev, ino)`-
//!   and PID-verified exit cleanup, `ALAN_GUI_CONTROL_IPC=0` opt-out, 1 MiB NDJSON framing,
//!   engine-thread marshaling, `observe`/`unobserve`, and `fail_closed_confirm_policy()`.
//! - **Channel B** (`viewport.sock`): physically separated presentation-only surface routed
//!   through the single non-bypassable choke point [`dispatch_viewport_ipc_request`],
//!   restricting `snapshot`/`query`/`observe` to `{alan.session.focus, alan.viewport.*}` and
//!   enforcing `AllowDecision::Allow` solely for the 10 mutable `alan.viewport.*` IDs while
//!   returning `AllowDecision::Deny` for every other control.

use std::collections::HashMap;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

use anyhow::Context as _;
use nsh_core::prelude::{Owner, spawn};
use nsh_ui_sdk::nsh_ui_agent::ipc::{
    IpcEvent, IpcId, IpcRequest, IpcResponse, register_socket_cleanup,
};
use nsh_ui_sdk::nsh_ui_agent::{AgentRegistry, ObserveGuard, ObserveOptions, UnobserveParams};
use nsh_ui_sdk::{
    ChannelPolicy, LiveAgentBridge, LiveBridgeError, dispatch_ipc_request_with_policy,
    use_agent_registry, use_live_agent_bridge,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::APP_ID;
use crate::agent_bridge::{dispatch_external_ipc_request, ids};
use crate::state::Store;

/// Maximum incoming NDJSON request line size (1 MiB).
const MAX_REQUEST_LINE_BYTES: usize = 1024 * 1024;
/// Maximum concurrent accepted connections per listener.
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
/// Bounded per-connection outbound queue so stalled observers never block the engine thread.
pub(crate) const MAX_OUTBOUND_QUEUE: usize = 64;
/// Dispatch timeout waiting on the NSH engine thread.
const ENGINE_DISPATCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Channel identity for IPC dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlChannel {
    /// Host-trusted Channel A (`control.sock`).
    Control,
    /// Sandboxed presentation-only Channel B (`viewport.sock`).
    Viewport,
}

/// Resolved runtime paths for Channel A and Channel B.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlIpcPaths {
    pub control_socket: PathBuf,
    pub viewport_socket: PathBuf,
    pub app_json: PathBuf,
}

/// Discovery manifest written atomically (`0o600`) to `app.json` after `control.sock` binds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppDiscovery {
    pub app_id: String,
    pub protocol: String,
    pub pid: u32,
    pub uid: u32,
    pub boot_id: String,
    pub socket: PathBuf,
    pub viewport_socket: PathBuf,
    pub started_at: u64,
}

pub(crate) struct ControlEnvelope {
    pub channel: ControlChannel,
    pub request: IpcRequest,
    pub reply_tx: std::sync::mpsc::SyncSender<IpcResponse>,
}

/// RAII handle owning both Channel A and Channel B listeners and cleanup guards.
pub struct ControlServerHandle {
    shutdown: Arc<AtomicBool>,
    control_socket: PathBuf,
    viewport_socket: PathBuf,
    app_json: PathBuf,
    owner_pid: u32,
    threads: Vec<JoinHandle<()>>,
    _socket_guards: Vec<nsh_ui_sdk::nsh_ui_agent::ipc::SocketCleanupGuard>,
}

impl ControlServerHandle {
    /// Returns the bound Channel A `control.sock` path.
    pub fn control_socket(&self) -> &Path {
        &self.control_socket
    }

    /// Returns the bound Channel B `viewport.sock` path.
    pub fn viewport_socket(&self) -> &Path {
        &self.viewport_socket
    }

    /// Returns the `app.json` manifest path.
    pub fn app_json(&self) -> &Path {
        &self.app_json
    }

    /// Gracefully shuts down listeners and removes `app.json` if still owned by `owner_pid`.
    pub fn shutdown(&mut self) {
        if !self.shutdown.swap(true, Ordering::SeqCst) {
            #[cfg(unix)]
            {
                let _ = UnixStream::connect(&self.control_socket);
                let _ = UnixStream::connect(&self.viewport_socket);
            }
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        remove_app_json_if_owned(&self.app_json, self.owner_pid);
        self._socket_guards.clear();
    }
}

impl Drop for ControlServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

static ACTIVE_CONTROL_SERVERS: OnceLock<Mutex<Option<ControlServerHandle>>> = OnceLock::new();
static EXIT_APP_JSON: OnceLock<Mutex<Option<(PathBuf, u32)>>> = OnceLock::new();
static APP_JSON_ATEXIT_INSTALLED: OnceLock<()> = OnceLock::new();

#[cfg(unix)]
extern "C" fn cleanup_app_json_at_exit() {
    let Some(lock) = EXIT_APP_JSON.get() else {
        return;
    };
    if let Some((path, pid)) = lock.try_lock().ok().and_then(|mut g| g.take()) {
        remove_app_json_if_owned(&path, pid);
    }
}

#[cfg(unix)]
fn register_app_json_exit_cleanup(path: &Path, pid: u32) {
    let lock = EXIT_APP_JSON.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((path.to_path_buf(), pid));
    }
    APP_JSON_ATEXIT_INSTALLED.get_or_init(|| {
        // SAFETY: `cleanup_app_json_at_exit` has `"C"` ABI, takes no args, and only runs
        // non-panicking `try_lock` + `read`/`remove_file`.
        unsafe {
            let _ = libc::atexit(cleanup_app_json_at_exit);
        }
    });
}

/// Returns `false` when `ALAN_GUI_CONTROL_IPC=0` (or `false`/`off`) opts out of IPC listeners.
pub fn is_control_ipc_enabled() -> bool {
    match std::env::var("ALAN_GUI_CONTROL_IPC") {
        Ok(val) => !matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

/// Returns the default per-user runtime directory for `Alan.app` IPC files (`control.sock`,
/// `viewport.sock`, and `app.json`).
pub fn default_runtime_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("alan");
        }
        std::env::temp_dir().join("alan")
    }
    #[cfg(not(target_os = "macos"))]
    {
        for key in ["XDG_STATE_HOME", "XDG_RUNTIME_DIR"] {
            if let Some(dir) = std::env::var_os(key).filter(|v| !v.is_empty()) {
                return PathBuf::from(dir).join("alan");
            }
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("alan");
        }
        std::env::temp_dir().join("alan")
    }
}

/// Resolves Channel A (`control.sock` + `app.json`) and Channel B (`viewport.sock`) paths,
/// honoring `ALAN_GUI_CONTROL_SOCKET` and `ALAN_GUI_VIEWPORT_SOCKET`.
pub fn resolve_control_ipc_paths() -> ControlIpcPaths {
    let base_dir = default_runtime_dir();
    let control_socket = std::env::var_os("ALAN_GUI_CONTROL_SOCKET")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| base_dir.join("control.sock"));
    let viewport_socket = std::env::var_os("ALAN_GUI_VIEWPORT_SOCKET")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| control_socket.with_file_name("viewport.sock"));
    let app_json = control_socket.with_file_name("app.json");
    ControlIpcPaths {
        control_socket,
        viewport_socket,
        app_json,
    }
}

/// Starts both Channel A (`control.sock` + `app.json`) and Channel B (`viewport.sock`) IPC
/// servers once per process on the NSH engine thread, attaching the ambient [`AgentRegistry`]
/// and an unmount-aware [`LiveAgentBridge`] via [`use_live_agent_bridge`].
pub fn start_control_servers(store: Store) {
    let bridge = use_live_agent_bridge();
    start_control_servers_with_bridge(store, use_agent_registry(), Some(bridge));
}

/// Starts both Channel A and Channel B IPC servers with an explicit optional [`AgentRegistry`].
pub fn start_control_servers_with_agent(store: Store, registry: Option<AgentRegistry>) {
    start_control_servers_with_bridge(store, registry, None);
}

#[cfg(unix)]
fn start_control_servers_with_bridge(
    _store: Store,
    registry: Option<AgentRegistry>,
    bridge: Option<LiveAgentBridge>,
) {
    if !is_control_ipc_enabled() {
        return;
    }
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let Some(registry) = registry else {
        return;
    };

    let paths = resolve_control_ipc_paths();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
    let engine_registry = registry.clone();
    Owner::detached().run(move || {
        drop(spawn(async move {
            while let Some(env) = rx.recv().await {
                let response = dispatch_for_channel_with_bridge(
                    &engine_registry,
                    bridge.as_ref(),
                    env.channel,
                    &env.request,
                );
                let _ = env.reply_tx.send(response);
            }
        }));
    });

    match start_control_servers_for_paths(&paths, registry, tx) {
        Ok(handle) => {
            tracing::info!(
                control_socket = %paths.control_socket.display(),
                viewport_socket = %paths.viewport_socket.display(),
                "alan-gui control IPC listening"
            );
            register_app_json_exit_cleanup(&paths.app_json, std::process::id());
            let lock = ACTIVE_CONTROL_SERVERS.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = lock.lock() {
                *guard = Some(handle);
            }
            register_signal_exit_cleanup();
        }
        Err(err) => tracing::warn!(error = %format!("{err:#}"), "alan-gui control IPC disabled"),
    }
}

#[cfg(not(unix))]
fn start_control_servers_with_bridge(
    _store: Store,
    _registry: Option<AgentRegistry>,
    _bridge: Option<LiveAgentBridge>,
) {
}

/// Gracefully shuts down active IPC servers and removes owned socket/`app.json` files.
pub fn shutdown_control_servers() {
    if let Some(lock) = ACTIVE_CONTROL_SERVERS.get()
        && let Ok(mut guard) = lock.lock()
        && let Some(mut handle) = guard.take()
    {
        tracing::info!("shutting down alan-gui control IPC servers");
        handle.shutdown();
    }
}

/// Returns `true` iff `id` is permitted to be observed or read over Channel B (`viewport.sock`).
pub fn is_viewport_allowlisted_id(id: &str) -> bool {
    id == ids::SESSION_FOCUS || is_viewport_mutable_id(id)
}

/// Returns `true` iff `id` is one of the mutable `alan.viewport.*` presentation controls.
pub fn is_viewport_mutable_id(id: &str) -> bool {
    matches!(
        id,
        ids::VIEWPORT_STAGE_TAB
            | ids::VIEWPORT_INSPECTOR_OPEN
            | ids::VIEWPORT_INSPECTOR_TAB
            | ids::VIEWPORT_DIFF_FILE
            | ids::VIEWPORT_TAPE_FRAME
            | ids::VIEWPORT_COMPOSER_DRAFT
            | ids::VIEWPORT_NAMESPACE
            | ids::VIEWPORT_NOTICE
    )
}

/// Builds the SDK [`ChannelPolicy`] for Channel B (`viewport.sock` & `aP` viewport hints):
/// read access is limited to [`is_viewport_allowlisted_id`], mutations are limited to
/// [`is_viewport_mutable_id`], and `ping` responses are tagged with `"channel": "viewport"`.
pub fn viewport_channel_policy() -> ChannelPolicy {
    ChannelPolicy::custom(is_viewport_allowlisted_id, |id, _| {
        is_viewport_mutable_id(id)
    })
    .with_channel_name("viewport")
}

/// Single non-bypassable choke point for ALL Channel B (`viewport.sock` & `aP` viewport hint)
/// requests, delegated to [`dispatch_ipc_request_with_policy`] with [`viewport_channel_policy`].
pub fn dispatch_viewport_ipc_request(registry: &AgentRegistry, req: &IpcRequest) -> IpcResponse {
    let policy = viewport_channel_policy();
    dispatch_ipc_request_with_policy(registry, req, None, &policy)
}

/// Applies an `aP`-native viewport presentation hint (`<agent>/machine/ui/*`) exclusively
/// through [`dispatch_viewport_ipc_request`].
///
/// Sandboxed agents never hold `control.sock` or `viewport.sock` handles; any presentation hint
/// ingested by `Alan.app` routes through this single choke point so it inherits the exact same
/// `alan.viewport.*` allowlist and `AllowDecision::Deny` enforcement.
pub fn apply_ap_viewport_hint(
    registry: &AgentRegistry,
    control_id: &str,
    value: Value,
) -> IpcResponse {
    let action = match control_id {
        ids::VIEWPORT_NAMESPACE => "press",
        ids::VIEWPORT_INSPECTOR_OPEN if value.is_boolean() => "setOpen",
        _ => "setValue",
    };
    let req = IpcRequest::new(
        "ap-viewport-hint",
        "act",
        json!({ "steps": [{ "ref": control_id, "action": action, "args": [value] }] }),
    );
    dispatch_viewport_ipc_request(registry, &req)
}

pub(crate) fn dispatch_for_channel_with_bridge(
    registry: &AgentRegistry,
    bridge: Option<&LiveAgentBridge>,
    channel: ControlChannel,
    req: &IpcRequest,
) -> IpcResponse {
    if let Some(bridge) = bridge
        && !bridge.is_attached()
    {
        return IpcResponse::err(
            req.id.clone(),
            "detached",
            LiveBridgeError::Detached.to_string(),
        );
    }
    dispatch_for_channel(registry, channel, req)
}

pub(crate) fn dispatch_for_channel(
    registry: &AgentRegistry,
    channel: ControlChannel,
    req: &IpcRequest,
) -> IpcResponse {
    let _span = tracing::debug_span!(
        "control_ipc.dispatch",
        channel = ?channel,
        method = %req.method,
        id = ?req.id
    )
    .entered();
    match channel {
        ControlChannel::Control => dispatch_external_ipc_request(registry, req),
        ControlChannel::Viewport => dispatch_viewport_ipc_request(registry, req),
    }
}

#[path = "control_ipc_unix.rs"]
mod unix;
pub use unix::read_live_app_discovery;
#[cfg(not(unix))]
pub(crate) use unix::remove_app_json_if_owned;
#[cfg(all(unix, test))]
pub(crate) use unix::{bind_control_listener, current_euid};
#[cfg(unix)]
pub(crate) use unix::{
    register_signal_exit_cleanup, remove_app_json_if_owned, start_control_servers_for_paths,
};

#[cfg(test)]
#[path = "control_ipc_tests.rs"]
mod tests;
