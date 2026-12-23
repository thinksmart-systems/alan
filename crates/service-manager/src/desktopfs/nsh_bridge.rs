//! `nsh-agent/0.3` semantic bridge discovery and NDJSON IPC client for `desktopfs`.
//!
//! When an allowlisted app exposes an `nsh-agent/0.3` socket (for example `Alan.app`,
//! `cadio`, `m3`, or `slowpage`), [`super::DesktopFs`] routes `apps/<id>/snapshot` and
//! `apps/<id>/act` through this semantic bridge rather than Accessibility pixel scraping.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;

use super::policy::normalize_app_key;
use super::types::{
    DesktopActionRequest, DesktopBackendError, DesktopBounds, DesktopUiElement,
    NSH_AGENT_PROTOCOL_PREFIX,
};

/// Maximum incoming NDJSON response size from an `nsh-agent/0.3` peer (1 MiB).
pub const MAX_NSH_IPC_LINE_BYTES: usize = 1024 * 1024;
/// Default connect/read/write timeout for one `nsh-agent/0.3` IPC round-trip.
pub const DEFAULT_NSH_IPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Resolved live `nsh-agent/0.3` bridge endpoint for one application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NshBridgeEndpoint {
    pub app_id: String,
    pub protocol: String,
    pub socket_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
}

/// On-disk `app.json` discovery manifest emitted by `nsh-ui-sdk` / `Alan.app`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NshAppDiscoveryManifest {
    pub app_id: String,
    pub protocol: String,
    pub pid: u32,
    pub uid: u32,
    #[serde(default)]
    pub boot_id: Option<String>,
    pub socket: PathBuf,
    #[serde(default)]
    pub viewport_socket: Option<PathBuf>,
    #[serde(default)]
    pub started_at: Option<u64>,
}

/// Pluggable semantic bridge client interface for `nsh-agent/0.3` applications.
#[async_trait]
pub trait NshAgentBridge: Send + Sync {
    /// Discover all currently reachable `nsh-agent/0.3` bridge endpoints.
    async fn discover_all(&self) -> Vec<NshBridgeEndpoint>;

    /// Resolve an `nsh-agent/0.3` endpoint matching `app_id`, optional `bundle_id`, or `display_name`.
    async fn discover_app(
        &self,
        app_id: &str,
        bundle_id: Option<&str>,
        display_name: &str,
    ) -> Option<NshBridgeEndpoint> {
        let targets = [
            normalize_app_key(app_id),
            bundle_id.map(normalize_app_key).unwrap_or_default(),
            normalize_app_key(display_name),
        ];
        self.discover_all().await.into_iter().find(|ep| {
            let ep_key = normalize_app_key(&ep.app_id);
            targets.iter().any(|t| !t.is_empty() && t == &ep_key)
        })
    }

    /// Fetch a structured `nsh-agent/0.3` semantic snapshot (`method = "snapshot"`).
    async fn snapshot(&self, endpoint: &NshBridgeEndpoint) -> Result<Value, DesktopBackendError>;

    /// Dispatch a structured `nsh-agent/0.3` semantic action (`method = "act"`).
    async fn act(
        &self,
        endpoint: &NshBridgeEndpoint,
        params: Value,
    ) -> Result<Value, DesktopBackendError>;
}

/// Convert a [`DesktopActionRequest`] into canonical `nsh-agent/0.3` `act` JSON parameters.
///
/// When Host-approved two-phase per-step `confirm_tokens` are supplied by [`super::DesktopFs`],
/// each token is injected **strictly into its corresponding step** (`steps[idx].confirmToken`)
/// per canonical `nsh-agent/0.3`.
pub fn build_nsh_act_params(
    request: &DesktopActionRequest,
    injected_confirm_tokens: &BTreeMap<usize, String>,
) -> Result<Value, ErrorCode> {
    let mut steps: Vec<Value> = if !request.steps.is_empty() {
        request
            .steps
            .iter()
            .map(|step| {
                json!({
                    "ref": step.target_ref,
                    "action": step.action,
                    "args": step.args,
                })
            })
            .collect()
    } else {
        let target_ref = request.target_ref.as_deref().ok_or(ErrorCode::BadRequest)?;
        let nsh_action = match request.action.as_str() {
            "click" | "press" => "press",
            "set_value" | "setValue" | "type_text" => "setValue",
            other => other,
        };
        let mut args = request.args.clone();
        if args.is_empty() {
            if let Some(val) = request.value.clone() {
                args.push(val);
            } else if let Some(text) = request.text.clone() {
                args.push(Value::String(text));
            }
        }
        vec![json!({
            "ref": target_ref,
            "action": nsh_action,
            "args": args,
        })]
    };

    for (idx, step) in steps.iter_mut().enumerate() {
        if let Some(token) = injected_confirm_tokens.get(&idx)
            && let Some(map) = step.as_object_mut()
        {
            map.insert("confirmToken".to_string(), Value::String(token.clone()));
        }
    }

    Ok(json!({ "steps": steps }))
}

/// Outcome of evaluating a canonical `nsh-agent/0.3` `act` response payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NshActEvaluation {
    /// Every step succeeded (`ok == true`).
    Succeeded,
    /// One or more steps require two-phase confirmation / approval, keyed by step index.
    ConfirmRequired {
        confirm_tokens: BTreeMap<usize, String>,
        reason: String,
    },
    /// Action failed or was denied by the target `nsh-agent/0.3` bridge.
    Failed { code: ErrorCode, reason: String },
}

fn is_confirm_error_code(code: &str) -> bool {
    matches!(
        code,
        "confirmation-required"
            | "confirmation_required"
            | "confirm-required"
            | "confirm_required"
            | "pending-approval"
            | "pending_approval"
    )
}

fn map_nsh_error_code(err: &str) -> ErrorCode {
    match err {
        "denied" | "forbidden" | "unauthorized" | "policy-denied" => ErrorCode::NoAccess,
        "not-found" | "not_found" => ErrorCode::NotFound,
        "invalid-request" | "bad-request" | "invalid-args" => ErrorCode::BadRequest,
        _ => ErrorCode::Io,
    }
}

/// Evaluate a canonical `nsh-agent/0.3` `act` result envelope (`{ ok, results: [...] }`).
pub fn evaluate_nsh_act_result(result: &Value) -> NshActEvaluation {
    // 1. Inspect canonical per-step `results[*]` array first, preserving confirmation tokens
    //    separately per step index so multi-step batches accumulate every step's challenge.
    if let Some(results) = result.get("results").and_then(Value::as_array) {
        let mut confirm_tokens = BTreeMap::new();
        let mut any_confirm_required = false;
        let mut first_confirm_reason: Option<String> = None;
        let mut first_hard_failure: Option<(ErrorCode, String)> = None;
        for (idx, step) in results.iter().enumerate() {
            let step_ok = step.get("ok").and_then(Value::as_bool).unwrap_or(true);
            let step_err = step.get("error").and_then(Value::as_str);
            let step_token = step
                .get("confirmToken")
                .or_else(|| step.get("confirm_token"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let step_detail = step
                .get("detail")
                .or_else(|| step.get("message"))
                .or_else(|| step.get("prompt"))
                .and_then(Value::as_str);
            if step_err.is_some_and(is_confirm_error_code) || (!step_ok && step_token.is_some()) {
                any_confirm_required = true;
                if let Some(tok) = step_token {
                    confirm_tokens.insert(idx, tok);
                }
                if first_confirm_reason.is_none() {
                    first_confirm_reason = Some(
                        step_detail
                            .or(step_err)
                            .unwrap_or(
                                "nsh-agent/0.3 step requires explicit two-phase confirmation approval",
                            )
                            .to_string(),
                    );
                }
                continue;
            }
            if !step_ok && first_hard_failure.is_none() {
                let err_code = step_err.unwrap_or("act-failed");
                let reason = step_detail
                    .map(|d| format!("{err_code}: {d}"))
                    .unwrap_or_else(|| err_code.to_string());
                first_hard_failure = Some((map_nsh_error_code(err_code), reason));
            }
        }
        if let Some((code, reason)) = first_hard_failure {
            return NshActEvaluation::Failed { code, reason };
        }
        if any_confirm_required {
            return NshActEvaluation::ConfirmRequired {
                confirm_tokens,
                reason: first_confirm_reason.unwrap_or_else(|| {
                    "nsh-agent/0.3 step requires explicit two-phase confirmation approval"
                        .to_string()
                }),
            };
        }
    }

    // 2. Inspect top-level confirmation/error indicators.
    let top_confirm = result
        .get("confirmRequired")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || result
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(is_confirm_error_code)
        || result
            .get("error")
            .and_then(|e| e.get("code").or(Some(e)))
            .and_then(Value::as_str)
            .is_some_and(is_confirm_error_code);
    if top_confirm {
        let mut confirm_tokens = BTreeMap::new();
        if let Some(token) = result
            .get("confirmToken")
            .or_else(|| result.get("confirm_token"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            confirm_tokens.insert(0, token.to_string());
        }
        let reason = result
            .get("detail")
            .or_else(|| result.get("message"))
            .or_else(|| result.get("prompt"))
            .or_else(|| result.get("error").and_then(|e| e.get("message")))
            .and_then(Value::as_str)
            .unwrap_or("nsh-agent/0.3 action requires explicit two-phase confirmToken approval")
            .to_string();
        return NshActEvaluation::ConfirmRequired {
            confirm_tokens,
            reason,
        };
    }

    if result.get("ok").and_then(Value::as_bool) == Some(false) {
        let err_code = result
            .get("error")
            .and_then(|e| e.get("code").or(Some(e)))
            .and_then(Value::as_str)
            .unwrap_or("act-failed");
        let reason = result
            .get("detail")
            .or_else(|| result.get("message"))
            .or_else(|| result.get("error").and_then(|e| e.get("message")))
            .and_then(Value::as_str)
            .unwrap_or(err_code)
            .to_string();
        return NshActEvaluation::Failed {
            code: map_nsh_error_code(err_code),
            reason,
        };
    }

    NshActEvaluation::Succeeded
}

/// Recursively redact minted `confirmToken` fields before surfacing results in agent-readable receipts.
pub fn redact_nsh_confirm_tokens(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut clean = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "confirmToken" || k == "confirm_token" {
                    clean.insert(k.clone(), Value::String("[REDACTED]".to_string()));
                } else {
                    clean.insert(k.clone(), redact_nsh_confirm_tokens(v));
                }
            }
            Value::Object(clean)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_nsh_confirm_tokens).collect()),
        other => other.clone(),
    }
}

/// Normalize an `nsh-agent/0.3` `snapshot` JSON document into [`DesktopUiElement`] entries.
pub fn extract_ui_elements_from_nsh_snapshot(raw: &Value) -> Vec<DesktopUiElement> {
    let Some(components) = raw.get("components").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(components.len());
    for item in components {
        let ref_id = item
            .get("ref")
            .or_else(|| item.get("state").and_then(|s| s.get("id")))
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if ref_id.is_empty() {
            continue;
        }
        let role = item
            .get("role")
            .or_else(|| item.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("control")
            .to_string();
        let label = item
            .get("label")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let value = item.get("value").or_else(|| item.get("state")).cloned();
        let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let focused = item
            .get("focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bounds = item.get("bounds").and_then(|b| {
            Some(DesktopBounds {
                x: b.get("x")?.as_i64()?.try_into().ok()?,
                y: b.get("y")?.as_i64()?.try_into().ok()?,
                width: b.get("width")?.as_u64()?.try_into().ok()?,
                height: b.get("height")?.as_u64()?.try_into().ok()?,
            })
        });
        let actions = item
            .get("actions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.push(DesktopUiElement {
            ref_id,
            role,
            label,
            value,
            enabled,
            focused,
            bounds,
            actions,
        });
    }
    out
}

/// Real Unix-domain-socket `nsh-agent/0.3` discovery and NDJSON client.
///
/// Only inspects explicitly configured discovery directories (never scans `$HOME` implicitly)
/// and verifies same-UID ownership on Unix before connecting.
pub struct UnixNshAgentBridge {
    discovery_dirs: Vec<PathBuf>,
    timeout: Duration,
    next_req_id: AtomicU64,
}

impl UnixNshAgentBridge {
    /// Construct a Unix socket bridge scanning only `discovery_dirs`.
    pub fn new(discovery_dirs: Vec<PathBuf>) -> Self {
        Self {
            discovery_dirs,
            timeout: DEFAULT_NSH_IPC_TIMEOUT,
            next_req_id: AtomicU64::new(1),
        }
    }

    /// Override the per-request IPC timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn candidate_manifests(&self) -> Vec<PathBuf> {
        let mut manifests = Vec::new();
        for dir in &self.discovery_dirs {
            let direct = dir.join("app.json");
            if direct.is_file() {
                manifests.push(direct);
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        let nested = path.join("app.json");
                        if nested.is_file() {
                            manifests.push(nested);
                        }
                    }
                }
            }
        }
        manifests.sort();
        manifests.dedup();
        manifests
    }

    #[cfg(unix)]
    async fn send_ndjson_request(
        &self,
        endpoint: &NshBridgeEndpoint,
        method: &str,
        params: Value,
    ) -> Result<Value, DesktopBackendError> {
        let req_num = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let req_id = format!("desktopfs-{req_num}");
        let payload = json!({
            "id": req_id,
            "method": method,
            "params": params,
        });
        let mut wire = serde_json::to_vec(&payload)
            .map_err(|err| DesktopBackendError::new(ErrorCode::BadRequest, err.to_string()))?;
        wire.push(b'\n');

        let fut = async {
            let stream = UnixStream::connect(&endpoint.socket_path)
                .await
                .map_err(|err| {
                    DesktopBackendError::new(
                        ErrorCode::Io,
                        format!(
                            "connect nsh-agent/0.3 socket `{}`: {err}",
                            endpoint.socket_path.display()
                        ),
                    )
                })?;
            let (read_half, mut write_half) = stream.into_split();
            write_half.write_all(&wire).await.map_err(|err| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("write nsh-agent/0.3 `{method}` request: {err}"),
                )
            })?;
            write_half.flush().await.map_err(|err| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("flush nsh-agent/0.3 `{method}` request: {err}"),
                )
            })?;

            let mut reader = BufReader::new(read_half);
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let available = reader.fill_buf().await.map_err(|err| {
                    DesktopBackendError::new(
                        ErrorCode::Io,
                        format!("read nsh-agent/0.3 `{method}` response: {err}"),
                    )
                })?;
                if available.is_empty() {
                    break;
                }
                if let Some(pos) = available.iter().position(|b| *b == b'\n') {
                    let take = pos + 1;
                    if raw.len().saturating_add(take) > MAX_NSH_IPC_LINE_BYTES {
                        return Err(DesktopBackendError::new(
                            ErrorCode::Io,
                            "nsh-agent/0.3 response exceeded 1 MiB limit",
                        ));
                    }
                    raw.extend_from_slice(&available[..take]);
                    reader.consume(take);
                    break;
                }
                let take = available.len().min(buf.len());
                if raw.len().saturating_add(take) > MAX_NSH_IPC_LINE_BYTES {
                    return Err(DesktopBackendError::new(
                        ErrorCode::Io,
                        "nsh-agent/0.3 response exceeded 1 MiB limit",
                    ));
                }
                buf[..take].copy_from_slice(&available[..take]);
                raw.extend_from_slice(&buf[..take]);
                reader.consume(take);
            }
            let resp: Value = serde_json::from_slice(&raw).map_err(|err| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("invalid nsh-agent/0.3 JSON response: {err}"),
                )
            })?;
            let ok = resp.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if ok {
                Ok(resp.get("result").cloned().unwrap_or(Value::Null))
            } else {
                let err_code = resp
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("error");
                let err_msg = resp
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("nsh-agent/0.3 bridge returned error");
                if err_code == "confirm-required" || err_code == "confirm_required" {
                    return Ok(resp);
                }
                let code = match err_code {
                    "denied" | "forbidden" | "unauthorized" => ErrorCode::NoAccess,
                    "invalid-request" | "bad-request" => ErrorCode::BadRequest,
                    "not-found" => ErrorCode::NotFound,
                    _ => ErrorCode::Io,
                };
                Err(DesktopBackendError::new(
                    code,
                    format!("nsh-agent/0.3 `{method}` failed ({err_code}): {err_msg}"),
                ))
            }
        };

        tokio::time::timeout(self.timeout, fut).await.map_err(|_| {
            DesktopBackendError::new(ErrorCode::Io, format!("nsh-agent/0.3 `{method}` timed out"))
        })?
    }

    #[cfg(not(unix))]
    async fn send_ndjson_request(
        &self,
        _endpoint: &NshBridgeEndpoint,
        _method: &str,
        _params: Value,
    ) -> Result<Value, DesktopBackendError> {
        Err(DesktopBackendError::new(
            ErrorCode::Unsupported,
            "Unix domain socket nsh-agent/0.3 IPC is unavailable on this platform",
        ))
    }
}

#[cfg(unix)]
fn read_verified_app_manifest(path: &Path) -> Option<NshBridgeEndpoint> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let euid = current_euid();
    if meta.uid() != euid {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    let doc: NshAppDiscoveryManifest = serde_json::from_slice(&raw).ok()?;
    if doc.uid != euid
        || !doc.protocol.starts_with(NSH_AGENT_PROTOCOL_PREFIX)
        || !is_pid_alive(doc.pid)
    {
        return None;
    }
    let sock_meta = std::fs::symlink_metadata(&doc.socket).ok()?;
    if !sock_meta.file_type().is_socket() || sock_meta.uid() != euid {
        return None;
    }
    Some(NshBridgeEndpoint {
        app_id: doc.app_id,
        protocol: doc.protocol,
        socket_path: doc.socket,
        pid: Some(doc.pid),
        boot_id: doc.boot_id,
    })
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

#[cfg(not(unix))]
fn read_verified_app_manifest(_path: &Path) -> Option<NshBridgeEndpoint> {
    None
}

#[cfg(unix)]
fn current_euid() -> u32 {
    static CACHED_UID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *CACHED_UID.get_or_init(|| {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .or_else(|_| std::process::Command::new("/usr/bin/id").arg("-u").output())
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    })
}

#[async_trait]
impl NshAgentBridge for UnixNshAgentBridge {
    async fn discover_all(&self) -> Vec<NshBridgeEndpoint> {
        let mut out = Vec::new();
        for manifest_path in self.candidate_manifests() {
            if let Some(ep) = read_verified_app_manifest(&manifest_path) {
                out.push(ep);
            }
        }
        out.sort_by(|a, b| a.app_id.cmp(&b.app_id));
        out
    }

    async fn snapshot(&self, endpoint: &NshBridgeEndpoint) -> Result<Value, DesktopBackendError> {
        self.send_ndjson_request(endpoint, "snapshot", json!({ "includeOffPage": false }))
            .await
    }

    async fn act(
        &self,
        endpoint: &NshBridgeEndpoint,
        params: Value,
    ) -> Result<Value, DesktopBackendError> {
        self.send_ndjson_request(endpoint, "act", params).await
    }
}

/// Recorded `nsh-agent/0.3` action call captured by [`MemoryNshAgentBridge`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedNshAction {
    pub app_id: String,
    pub params: Value,
}

#[derive(Default)]
struct MemoryNshState {
    endpoints: BTreeMap<String, NshBridgeEndpoint>,
    snapshots: BTreeMap<String, Value>,
    act_responses: BTreeMap<String, Value>,
    act_errors: BTreeMap<String, DesktopBackendError>,
    confirm_tokens: BTreeMap<String, String>,
    step_confirm_tokens: BTreeMap<String, (BTreeMap<usize, String>, bool)>,
    recorded_actions: Vec<RecordedNshAction>,
    snapshot_calls: usize,
    action_delay: Option<Duration>,
}

/// Deterministic in-memory [`NshAgentBridge`] for automated tests on macOS and Linux CI.
#[derive(Clone, Default)]
pub struct MemoryNshAgentBridge {
    state: Arc<Mutex<MemoryNshState>>,
    in_flight_act_started: Arc<tokio::sync::Notify>,
}

impl MemoryNshAgentBridge {
    /// Create an empty [`MemoryNshAgentBridge`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Wait until an in-flight `act` call has entered backend dispatch.
    pub async fn wait_for_act_start(&self) {
        self.in_flight_act_started.notified().await;
    }

    /// Register a mock `nsh-agent/0.3` app with its semantic snapshot document.
    pub fn register_app(&self, app_id: impl Into<String>, snapshot: Value) {
        let app_id = app_id.into();
        let key = normalize_app_key(&app_id);
        let endpoint = NshBridgeEndpoint {
            app_id,
            protocol: NSH_AGENT_PROTOCOL_PREFIX.to_string(),
            socket_path: PathBuf::from(format!("/mem/nsh/{key}.sock")),
            pid: Some(4242),
            boot_id: Some(format!("mem-{key}")),
        };
        if let Ok(mut guard) = self.state.lock() {
            guard.endpoints.insert(key.clone(), endpoint);
            guard.snapshots.insert(key, snapshot);
        }
    }

    /// Require a specific two-phase `confirmToken` for `app_id` before executing `act`.
    pub fn require_confirm_token(&self, app_id: &str, token: impl Into<String>) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .confirm_tokens
                .insert(normalize_app_key(app_id), token.into());
        }
    }

    /// Require distinct per-step `confirmToken` values for a multi-step batch on `app_id`.
    /// When `stop_on_first` is true, challenges are emitted sequentially one step at a time.
    pub fn require_step_confirm_tokens(
        &self,
        app_id: &str,
        step_tokens: BTreeMap<usize, String>,
        stop_on_first: bool,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .step_confirm_tokens
                .insert(normalize_app_key(app_id), (step_tokens, stop_on_first));
        }
    }

    /// Configure a custom `act` result payload for `app_id`.
    pub fn set_act_response(&self, app_id: &str, response: Value) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .act_responses
                .insert(normalize_app_key(app_id), response);
        }
    }

    /// Inject a simulated backend error returned by `act` (for example a post-dispatch I/O timeout).
    pub fn set_act_error(&self, app_id: &str, err: Option<DesktopBackendError>) {
        if let Ok(mut guard) = self.state.lock() {
            let key = normalize_app_key(app_id);
            if let Some(error) = err {
                guard.act_errors.insert(key, error);
            } else {
                guard.act_errors.remove(&key);
            }
        }
    }

    /// Configure an artificial delay during `act` (used to verify immediate Takeover cancellation).
    pub fn set_action_delay(&self, delay: Option<Duration>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.action_delay = delay;
        }
    }

    /// Return all `act` requests routed through this semantic bridge.
    pub fn recorded_actions(&self) -> Vec<RecordedNshAction> {
        self.state
            .lock()
            .map(|g| g.recorded_actions.clone())
            .unwrap_or_default()
    }

    /// Return how many `snapshot` calls were served by this semantic bridge.
    pub fn snapshot_calls(&self) -> usize {
        self.state.lock().map(|g| g.snapshot_calls).unwrap_or(0)
    }
}

#[async_trait]
impl NshAgentBridge for MemoryNshAgentBridge {
    async fn discover_all(&self) -> Vec<NshBridgeEndpoint> {
        self.state
            .lock()
            .map(|g| g.endpoints.values().cloned().collect())
            .unwrap_or_default()
    }

    async fn snapshot(&self, endpoint: &NshBridgeEndpoint) -> Result<Value, DesktopBackendError> {
        let key = normalize_app_key(&endpoint.app_id);
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory bridge poisoned"))?;
        guard.snapshot_calls = guard.snapshot_calls.saturating_add(1);
        guard.snapshots.get(&key).cloned().ok_or_else(|| {
            DesktopBackendError::new(
                ErrorCode::NotFound,
                format!("no mock nsh snapshot for `{}`", endpoint.app_id),
            )
        })
    }

    async fn act(
        &self,
        endpoint: &NshBridgeEndpoint,
        params: Value,
    ) -> Result<Value, DesktopBackendError> {
        let key = normalize_app_key(&endpoint.app_id);
        let delay = self.state.lock().ok().and_then(|g| g.action_delay);
        self.in_flight_act_started.notify_waiters();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "memory bridge poisoned"))?;
        if let Some(err) = guard.act_errors.get(&key).cloned() {
            return Err(err);
        }
        if let Some((expected_map, stop_on_first)) = guard.step_confirm_tokens.get(&key).cloned() {
            let steps = params
                .get("steps")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut results = Vec::with_capacity(steps.len());
            let mut missing_any = false;
            for (idx, step) in steps.iter().enumerate() {
                if let Some(expected) = expected_map.get(&idx) {
                    let provided = step.get("confirmToken").and_then(Value::as_str);
                    if provided != Some(expected.as_str()) {
                        missing_any = true;
                        results.push(json!({
                            "ok": false,
                            "error": "confirmation-required",
                            "detail": format!("step {idx} confirmToken required for `{}`", endpoint.app_id),
                            "confirmToken": expected,
                        }));
                        if stop_on_first {
                            break;
                        }
                        continue;
                    }
                }
                results.push(json!({ "ok": true }));
            }
            if missing_any {
                return Ok(json!({ "ok": false, "results": results }));
            }
        }
        if let Some(required_token) = guard.confirm_tokens.get(&key).cloned() {
            let steps = params
                .get("steps")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let all_confirmed = !steps.is_empty()
                && steps.iter().all(|step| {
                    step.get("confirmToken").and_then(Value::as_str)
                        == Some(required_token.as_str())
                });
            if !all_confirmed {
                return Ok(json!({
                    "ok": false,
                    "results": [{
                        "ok": false,
                        "error": "confirmation-required",
                        "detail": format!("two-phase confirmToken required for `{}`", endpoint.app_id),
                        "confirmToken": required_token,
                    }]
                }));
            }
        }
        guard.recorded_actions.push(RecordedNshAction {
            app_id: endpoint.app_id.clone(),
            params: params.clone(),
        });
        Ok(guard
            .act_responses
            .get(&key)
            .cloned()
            .unwrap_or_else(|| json!({ "ok": true, "results": [{ "ok": true }] })))
    }
}

#[cfg(test)]
mod step_confirm_tests {
    use alan_ap::{Fid, FileServer, OpenMode};

    use super::*;
    use crate::desktopfs::{
        DesktopActionReceipt, DesktopAppDriver, DesktopAppRecord, DesktopFs, DesktopFsConfig,
        MemoryDesktopPlatform,
    };

    #[tokio::test]
    async fn multistep_nsh_batch_preserves_distinct_per_step_confirm_tokens() {
        let platform = Arc::new(MemoryDesktopPlatform::new());
        platform.seed_app(DesktopAppRecord {
            id: "alan-gui".to_string(),
            bundle_id: Some("alan-gui".to_string()),
            display_name: "Alan".to_string(),
            pid: Some(804),
            driver: DesktopAppDriver::NshAgent,
            nsh_protocol: Some("nsh-agent/0.3".to_string()),
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        let nsh = Arc::new(MemoryNshAgentBridge::new());
        nsh.register_app("alan-gui", json!({ "elements": [] }));
        let act_path = ["apps", "alan-gui", "act"].map(str::to_string);
        let base_steps = json!([
            { "ref": "btn-a", "action": "press", "args": [] },
            { "ref": "btn-b", "action": "press", "args": [] }
        ]);
        for stop_on_first in [false, true] {
            nsh.require_step_confirm_tokens(
                "alan-gui",
                BTreeMap::from([
                    (0usize, "tok-step-zero".to_string()),
                    (1usize, "tok-step-one".to_string()),
                ]),
                stop_on_first,
            );
            let desktop = Arc::new(DesktopFs::new(
                platform.clone(),
                nsh.clone(),
                DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
            ));
            let mut next_approval: Option<String> = None;
            let mut completed = false;
            for _ in 0..4 {
                let mut req = json!({ "action": "batch", "steps": base_steps });
                if let Some(id) = next_approval.take() {
                    req["human_yield_approval_id"] = Value::String(id);
                }
                let fid = Fid::new(60);
                desktop.walk(Fid::ROOT, fid, &act_path).await.unwrap();
                desktop.open(fid, OpenMode::Write).await.unwrap();
                let payload = serde_json::to_vec(&req).unwrap();
                desktop.write(fid, 0, &payload).await.unwrap();
                match desktop.clunk(fid).await {
                    Ok(()) => {
                        completed = true;
                        break;
                    }
                    Err(ErrorCode::NoAccess) => {
                        let rfid = Fid::new(61);
                        desktop.walk(Fid::ROOT, rfid, &act_path).await.unwrap();
                        desktop.open(rfid, OpenMode::Read).await.unwrap();
                        let raw = desktop.read(rfid, 0, 8192).await.unwrap();
                        desktop.clunk(rfid).await.unwrap();
                        let text = String::from_utf8(raw.clone()).unwrap();
                        assert!(!text.contains("tok-step-zero") && !text.contains("tok-step-one"));
                        let receipt: DesktopActionReceipt = serde_json::from_slice(&raw).unwrap();
                        let yid = receipt.yield_request.expect("yield").yield_id;
                        desktop.approve_yield(&yid).await.unwrap();
                        next_approval = Some(yid);
                    }
                    Err(other) => panic!("unexpected error: {other:?}"),
                }
            }
            assert!(completed, "batch failed (stop_on_first={stop_on_first})");
            let last = nsh.recorded_actions().pop().expect("recorded batch action");
            let sent = last.params["steps"].as_array().unwrap();
            assert_eq!(sent[0]["confirmToken"], "tok-step-zero");
            assert_eq!(sent[1]["confirmToken"], "tok-step-one");
        }
    }
}
