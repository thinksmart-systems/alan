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
    ActParams, ActResult, IpcEvent, IpcId, IpcRequest, IpcResponse, PingResult, SnapshotResult,
    register_socket_cleanup,
};
use nsh_ui_sdk::nsh_ui_agent::{
    ActOptions, AgentActionRequest, AgentComponent, AgentErrorCode, AgentQueryOptions,
    AgentQueryResult, AgentRegistry, AgentSnapshotOptions, AgentStepResult, AllowDecision,
    MAX_SNAPSHOT_COMPONENTS, ObserveGuard, ObserveOptions, UnobserveParams,
};
use nsh_ui_sdk::{AllowDecisionPolicy, dispatch_ipc_request, use_agent_registry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::APP_ID;
use crate::agent_bridge::{dispatch_external_ipc_request, ids, resolve_control_id};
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
/// servers once per process on the NSH engine thread, attaching the ambient [`AgentRegistry`].
pub fn start_control_servers(store: Store) {
    start_control_servers_with_agent(store, use_agent_registry());
}

/// Starts both Channel A and Channel B IPC servers with an explicit optional [`AgentRegistry`].
#[cfg(unix)]
pub fn start_control_servers_with_agent(_store: Store, registry: Option<AgentRegistry>) {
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
                let response = dispatch_for_channel(&engine_registry, env.channel, &env.request);
                let _ = env.reply_tx.send(response);
            }
        }));
    });

    match start_control_servers_for_paths(&paths, registry, tx) {
        Ok(handle) => {
            register_app_json_exit_cleanup(&paths.app_json, std::process::id());
            let lock = ACTIVE_CONTROL_SERVERS.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = lock.lock() {
                *guard = Some(handle);
            }
            register_signal_exit_cleanup();
        }
        Err(err) => eprintln!("alan-gui control IPC disabled: {err:#}"),
    }
}

#[cfg(not(unix))]
pub fn start_control_servers_with_agent(_store: Store, _registry: Option<AgentRegistry>) {}

/// Gracefully shuts down active IPC servers and removes owned socket/`app.json` files.
pub fn shutdown_control_servers() {
    if let Some(lock) = ACTIVE_CONTROL_SERVERS.get()
        && let Ok(mut guard) = lock.lock()
        && let Some(mut handle) = guard.take()
    {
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
            | ids::VIEWPORT_BAY_OPEN
            | ids::VIEWPORT_INSPECTOR_OPEN
            | ids::VIEWPORT_INSPECTOR_TAB
            | ids::VIEWPORT_DIFF_FILE
            | ids::VIEWPORT_TAPE_FRAME
            | ids::VIEWPORT_COMPOSER_DRAFT
            | ids::VIEWPORT_NAMESPACE
            | ids::VIEWPORT_NOTICE
    )
}

fn json_ok_or_err(id: IpcId, payload: impl Serialize) -> IpcResponse {
    match serde_json::to_value(payload) {
        Ok(val) => IpcResponse::ok(id, val),
        Err(err) => IpcResponse::err(id, "internal-error", err.to_string()),
    }
}

/// Single non-bypassable choke point for ALL Channel B (`viewport.sock` & `aP` viewport hint)
/// requests.
///
/// - `ping`: returns `PingResult::current_rust()` tagged with `"channel": "viewport"`.
/// - `snapshot` / `query`: strictly filters `components` to [`is_viewport_allowlisted_id`]
///   and clears any `query.items` when the target is not allowlisted.
/// - `act`: resolves `"expect"` and mutation steps against [`is_viewport_mutable_id`] using an
///   [`AllowDecisionPolicy`] that returns `AllowDecision::Deny` for every non-viewport control
///   (including `alan.session.focus`, `alan.yield.*`, `alan.settings.posture`, `alan.mount.*`,
///   `alan.stage.rollback`, and `alan.composer.submit`) before any handler can execute.
pub fn dispatch_viewport_ipc_request(registry: &AgentRegistry, req: &IpcRequest) -> IpcResponse {
    match req.method.as_str() {
        "ping" => match serde_json::to_value(PingResult::current_rust()) {
            Ok(mut val) => {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("channel".to_string(), json!("viewport"));
                }
                IpcResponse::ok(req.id.clone(), val)
            }
            Err(err) => IpcResponse::err(req.id.clone(), "internal-error", err.to_string()),
        },
        "snapshot" => {
            let params: AgentSnapshotOptions = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        req.id.clone(),
                        "invalid-request",
                        format!("Invalid snapshot params: {err}"),
                    );
                }
            };
            let full = registry.snapshot_page(&AgentSnapshotOptions {
                section: params.section.clone(),
                include_off_page: params.include_off_page,
                limit: Some(0),
            });
            let mut filtered: Vec<AgentComponent> = full
                .components
                .into_iter()
                .filter(|c| component_is_viewport_allowlisted(registry, c))
                .collect();
            let limit = params.limit.unwrap_or(MAX_SNAPSHOT_COMPONENTS);
            let more = (limit > 0 && filtered.len() > limit).then(|| {
                let omitted = filtered.len() - limit;
                filtered.truncate(limit);
                omitted
            });
            json_ok_or_err(
                req.id.clone(),
                SnapshotResult {
                    components: filtered,
                    more,
                },
            )
        }
        "query" => {
            let params: AgentQueryOptions = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        req.id.clone(),
                        "invalid-request",
                        format!("Invalid query params: {err}"),
                    );
                }
            };
            let raw = registry.query(&params);
            let components: Vec<AgentComponent> = raw
                .components
                .into_iter()
                .filter(|c| component_is_viewport_allowlisted(registry, c))
                .collect();
            let items = if components.is_empty() {
                raw.items.map(|_| Vec::new())
            } else {
                raw.items
            };
            json_ok_or_err(req.id.clone(), AgentQueryResult { components, items })
        }
        "act" => {
            let params: ActParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        req.id.clone(),
                        "invalid-request",
                        format!("Invalid act params: {err}"),
                    );
                }
            };
            let policy = viewport_allow_policy(registry);
            let has_denied_expect = params.steps.iter().any(|step| {
                step.action == "expect"
                    && !target_is_viewport_allowlisted(registry, &step.r#ref, step.row.as_deref())
            });
            if !has_denied_expect {
                return dispatch_ipc_request(registry, req, Some(&policy));
            }
            json_ok_or_err(
                req.id.clone(),
                execute_viewport_steps_with_expect_guard(registry, &params, &policy),
            )
        }
        other => IpcResponse::err(
            req.id.clone(),
            "unknown-method",
            format!("Unknown method: {other}"),
        ),
    }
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
        ids::VIEWPORT_BAY_OPEN | ids::VIEWPORT_INSPECTOR_OPEN if value.is_boolean() => "setOpen",
        _ => "setValue",
    };
    let req = IpcRequest::new(
        "ap-viewport-hint",
        "act",
        json!({ "steps": [{ "ref": control_id, "action": action, "args": [value] }] }),
    );
    dispatch_viewport_ipc_request(registry, &req)
}

fn viewport_allow_policy(registry: &AgentRegistry) -> AllowDecisionPolicy {
    let reg = registry.clone();
    Arc::new(move |auth_req: &AgentActionRequest| {
        if resolve_control_id(&reg, &auth_req.r#ref)
            .as_deref()
            .is_some_and(is_viewport_mutable_id)
        {
            AllowDecision::Allow
        } else {
            AllowDecision::Deny
        }
    })
}

fn execute_viewport_steps_with_expect_guard(
    registry: &AgentRegistry,
    params: &ActParams,
    policy: &AllowDecisionPolicy,
) -> ActResult {
    let decider_ref = policy.as_ref() as &dyn Fn(&AgentActionRequest) -> AllowDecision;
    let mut results = Vec::with_capacity(params.steps.len());
    let mut appeared = Vec::new();
    let mut stopped_at = None;

    for (idx, step) in params.steps.iter().enumerate() {
        let step_res = if step.action == "expect"
            && !target_is_viewport_allowlisted(registry, &step.r#ref, step.row.as_deref())
        {
            AgentStepResult::failure(&step.r#ref, &step.action, AgentErrorCode::Denied)
        } else {
            let batch = registry.act_batch(
                std::slice::from_ref(step),
                ActOptions {
                    allow_decision: Some(decider_ref),
                    continue_on_error: false,
                    ..Default::default()
                },
            );
            for r in batch.appeared {
                if !appeared.contains(&r) {
                    appeared.push(r);
                }
            }
            batch.results.into_iter().next().unwrap_or_else(|| {
                AgentStepResult::failure(&step.r#ref, &step.action, AgentErrorCode::Denied)
            })
        };
        let failed = !step_res.ok;
        results.push(step_res);
        if failed && !params.continue_on_error {
            stopped_at = Some(idx);
            break;
        }
    }

    ActResult {
        ok: results.iter().all(|r| r.ok),
        stopped_at,
        appeared,
        // Do not expose changes to controls outside the viewport allowlist.
        changes: Vec::new(),
        changes_truncated: None,
        results,
    }
}

fn component_is_viewport_allowlisted(registry: &AgentRegistry, comp: &AgentComponent) -> bool {
    comp.state
        .get("id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| resolve_control_id(registry, &comp.r#ref))
        .as_deref()
        .is_some_and(is_viewport_allowlisted_id)
}

fn target_is_viewport_allowlisted(
    registry: &AgentRegistry,
    target: &str,
    row_filter: Option<&str>,
) -> bool {
    let components = registry.snapshot(&AgentSnapshotOptions {
        include_off_page: Some(true),
        limit: Some(0),
        ..Default::default()
    });
    let row_needle = row_filter.map(str::trim).filter(|s| !s.is_empty());
    let matches_row = |c: &AgentComponent| {
        row_needle.is_none_or(|r| {
            c.row
                .as_deref()
                .is_some_and(|cr| cr.eq_ignore_ascii_case(r))
        })
    };

    if let Some(comp) = components.iter().find(|c| c.r#ref == target) {
        return component_is_viewport_allowlisted(registry, comp);
    }
    if let Some((sec_part, lbl_part)) = target.rsplit_once(" > ") {
        let (sec_needle, lbl_needle) = (
            sec_part.trim().to_ascii_lowercase(),
            lbl_part.trim().to_ascii_lowercase(),
        );
        let matches: Vec<&AgentComponent> = components
            .iter()
            .filter(|c| {
                matches_row(c)
                    && c.label
                        .as_deref()
                        .is_some_and(|l| l.trim().to_ascii_lowercase() == lbl_needle)
                    && c.section
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&sec_needle))
            })
            .collect();
        if matches.len() == 1 {
            return component_is_viewport_allowlisted(registry, matches[0]);
        }
    }
    let trimmed = target.trim().to_ascii_lowercase();
    let label_matches: Vec<&AgentComponent> = components
        .iter()
        .filter(|c| {
            matches_row(c)
                && c.label
                    .as_deref()
                    .is_some_and(|l| l.trim().to_ascii_lowercase() == trimmed)
        })
        .collect();
    if label_matches.len() == 1 {
        return component_is_viewport_allowlisted(registry, label_matches[0]);
    }
    components
        .iter()
        .find(|c| {
            matches_row(c)
                && (c.state.get("id").and_then(Value::as_str) == Some(target)
                    || resolve_control_id(registry, &c.r#ref).as_deref() == Some(target))
        })
        .is_some_and(|comp| component_is_viewport_allowlisted(registry, comp))
}

pub(crate) fn dispatch_for_channel(
    registry: &AgentRegistry,
    channel: ControlChannel,
    req: &IpcRequest,
) -> IpcResponse {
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
