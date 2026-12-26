//! Loopback HTTP + WebSocket CDP transport and isolated Chromium launcher.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

use super::cdp::{CdpTargetInfo, CdpTransport};
use super::policy::{
    redact_browser_secrets, resolve_browser_storage_dirs, validate_isolated_profile_dir,
    validate_loopback_endpoint_url,
};
use super::types::{BrowserBackendError, MAX_SCREENSHOT_BYTES};

const CDP_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const CDP_WS_TIMEOUT: Duration = Duration::from_secs(15);
const CHROMIUM_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

/// Configuration for an isolated Workstation-owned Chromium instance.
#[derive(Debug, Clone)]
pub struct IsolatedChromiumConfig {
    pub profile_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub chromium_bin: Option<PathBuf>,
    pub cdp_endpoint_url: Option<String>,
    pub headless: bool,
}

impl IsolatedChromiumConfig {
    /// Validate that both `profile_dir` and `downloads_dir` are strictly isolated from
    /// primary-browser stores (`~/Library`, Chrome/Safari/Firefox profiles), and that any
    /// explicit `cdp_endpoint_url` is loopback-only.
    pub fn validate(&self) -> Result<(PathBuf, PathBuf), BrowserBackendError> {
        let profile = validate_isolated_profile_dir(&self.profile_dir)?;
        let downloads = validate_isolated_profile_dir(&self.downloads_dir)?;
        if let Some(url) = self.cdp_endpoint_url.as_deref() {
            validate_loopback_endpoint_url(url)?;
        }
        Ok((profile, downloads))
    }
}

struct ManagedChromiumProcess {
    endpoint_base_url: String,
    child: Option<Child>,
}

impl Drop for ManagedChromiumProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

/// Real loopback HTTP + WebSocket CDP transport (`reqwest` + `tokio-tungstenite`).
pub struct WsCdpTransport {
    http: reqwest::Client,
    config: Option<IsolatedChromiumConfig>,
    explicit_base_url: Option<String>,
    managed: Mutex<Option<ManagedChromiumProcess>>,
    next_rpc_id: AtomicU64,
}

impl WsCdpTransport {
    /// Connect to an already-running loopback CDP or extension relay HTTP endpoint.
    pub fn connect_loopback(base_url: impl Into<String>) -> Result<Self, BrowserBackendError> {
        let raw = base_url.into();
        let parsed = validate_loopback_endpoint_url(&raw)?;
        let normalized = parsed.as_str().trim_end_matches('/').to_string();
        Ok(Self {
            http: build_http_client()?,
            config: None,
            explicit_base_url: Some(normalized),
            managed: Mutex::new(None),
            next_rpc_id: AtomicU64::new(1),
        })
    }

    /// Create a transport backed by an isolated persistent Chromium launcher (or explicit CDP URL).
    pub fn isolated(config: IsolatedChromiumConfig) -> Result<Self, BrowserBackendError> {
        config.validate()?;
        let explicit_base_url = config
            .cdp_endpoint_url
            .as_deref()
            .map(|u| u.trim_end_matches('/').to_string());
        Ok(Self {
            http: build_http_client()?,
            config: Some(config),
            explicit_base_url,
            managed: Mutex::new(None),
            next_rpc_id: AtomicU64::new(1),
        })
    }

    async fn ensure_endpoint_base(&self) -> Result<String, BrowserBackendError> {
        if let Some(url) = self.explicit_base_url.as_ref() {
            return Ok(url.clone());
        }
        let mut guard = self.managed.lock().await;
        if let Some(proc_state) = guard.as_mut() {
            let alive = proc_state
                .child
                .as_mut()
                .is_none_or(|child| matches!(child.try_wait(), Ok(None)));
            if alive {
                return Ok(proc_state.endpoint_base_url.clone());
            }
            *guard = None;
        }
        let config = self.config.as_ref().ok_or_else(|| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_UNCONFIGURED",
                "no CDP endpoint or isolated Chromium configuration provided",
            )
        })?;
        let launched = spawn_isolated_chromium(config).await?;
        let url = launched.endpoint_base_url.clone();
        *guard = Some(launched);
        Ok(url)
    }

    async fn resolve_target_ws_url(&self, target_id: &str) -> Result<String, BrowserBackendError> {
        let targets = self.list_targets().await?;
        let target = targets
            .into_iter()
            .find(|t| t.id == target_id)
            .ok_or_else(|| {
                BrowserBackendError::new(
                    ErrorCode::NotFound,
                    "BROWSER_TAB_NOT_FOUND",
                    format!("browser tab `{target_id}` not found"),
                )
            })?;
        let ws_url = target.web_socket_debugger_url.ok_or_else(|| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_NO_WS_URL",
                format!("target `{target_id}` did not expose a WebSocket debugger URL"),
            )
        })?;
        validate_loopback_endpoint_url(&ws_url)?;
        Ok(ws_url)
    }
}

#[async_trait]
impl CdpTransport for WsCdpTransport {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError> {
        let base = self.ensure_endpoint_base().await?;
        let resp = self
            .http
            .get(format!("{base}/json/list"))
            .timeout(CDP_HTTP_TIMEOUT)
            .send()
            .await
            .map_err(|err| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_CDP_HTTP_FAILED",
                    format!("failed listing CDP targets: {err}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_HTTP_STATUS",
                format!("CDP /json/list returned HTTP {}", resp.status()),
            ));
        }
        let targets: Vec<CdpTargetInfo> = resp.json().await.map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_DECODE_FAILED",
                format!("failed decoding CDP target list: {err}"),
            )
        })?;
        Ok(targets
            .into_iter()
            .filter(|t| t.target_type.is_empty() || t.target_type == "page")
            .collect())
    }

    async fn create_target(&self, url: &str) -> Result<CdpTargetInfo, BrowserBackendError> {
        let base = self.ensure_endpoint_base().await?;
        let endpoint = format!("{base}/json/new?{}", percent_encode_component(url));
        let resp = self
            .http
            .put(&endpoint)
            .timeout(CDP_HTTP_TIMEOUT)
            .send()
            .await
            .map_err(|err| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_CDP_OPEN_FAILED",
                    format!("failed creating CDP target: {err}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_OPEN_STATUS",
                format!("CDP /json/new returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<CdpTargetInfo>().await.map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_DECODE_FAILED",
                format!("failed decoding created CDP target: {err}"),
            )
        })
    }

    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError> {
        let base = self.ensure_endpoint_base().await?;
        let endpoint = format!("{base}/json/close/{}", percent_encode_component(target_id));
        let resp = self
            .http
            .get(&endpoint)
            .timeout(CDP_HTTP_TIMEOUT)
            .send()
            .await
            .map_err(|err| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_CDP_CLOSE_FAILED",
                    format!("failed closing CDP target: {err}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_TAB_NOT_FOUND",
                format!("CDP /json/close returned HTTP {}", resp.status()),
            ));
        }
        Ok(())
    }

    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError> {
        let ws_url = self.resolve_target_ws_url(target_id).await?;
        let rpc_id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::to_string(&json!({
            "id": rpc_id,
            "method": method,
            "params": params,
        }))
        .map_err(|_| {
            BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_CDP_ENCODE_FAILED",
                "failed encoding CDP JSON-RPC command",
            )
        })?;

        let (mut ws, _) =
            tokio::time::timeout(CDP_WS_TIMEOUT, tokio_tungstenite::connect_async(&ws_url))
                .await
                .map_err(|_| {
                    BrowserBackendError::new(
                        ErrorCode::Io,
                        "BROWSER_CDP_WS_TIMEOUT",
                        "timed out connecting to CDP target WebSocket",
                    )
                })?
                .map_err(|err| {
                    BrowserBackendError::new(
                        ErrorCode::Io,
                        "BROWSER_CDP_WS_CONNECT_FAILED",
                        format!("failed connecting to CDP WebSocket: {err}"),
                    )
                })?;

        tokio::time::timeout(CDP_WS_TIMEOUT, ws.send(Message::Text(payload.into())))
            .await
            .map_err(|_| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_CDP_WS_SEND_TIMEOUT",
                    "timed out sending CDP command",
                )
            })?
            .map_err(|err| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_CDP_WS_SEND_FAILED",
                    format!("failed sending CDP command: {err}"),
                )
            })?;

        let response = tokio::time::timeout(CDP_WS_TIMEOUT, async {
            while let Some(frame) = ws.next().await {
                let msg = frame.map_err(|err| {
                    BrowserBackendError::new(
                        ErrorCode::Io,
                        "BROWSER_CDP_WS_READ_FAILED",
                        format!("failed reading CDP WebSocket frame: {err}"),
                    )
                })?;
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8(b.to_vec()).map_err(|_| {
                        BrowserBackendError::new(
                            ErrorCode::Io,
                            "BROWSER_CDP_WS_INVALID_UTF8",
                            "CDP WebSocket returned non-UTF-8 binary payload",
                        )
                    })?,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                };
                if text.len() > MAX_SCREENSHOT_BYTES * 2 {
                    return Err(BrowserBackendError::new(
                        ErrorCode::BadRequest,
                        "BROWSER_CDP_FRAME_TOO_LARGE",
                        "CDP response exceeded maximum frame budget",
                    ));
                }
                let value: Value = serde_json::from_str(&text).map_err(|err| {
                    BrowserBackendError::new(
                        ErrorCode::Io,
                        "BROWSER_CDP_JSON_DECODE",
                        format!("invalid CDP JSON frame: {err}"),
                    )
                })?;
                if value.get("id").and_then(Value::as_u64) == Some(rpc_id) {
                    if let Some(err_obj) = value.get("error") {
                        let msg = err_obj
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("CDP command returned an error");
                        return Err(BrowserBackendError::new(
                            ErrorCode::Io,
                            "BROWSER_CDP_RPC_ERROR",
                            redact_browser_secrets(msg),
                        ));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            Err(BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_WS_CLOSED",
                "CDP target closed WebSocket before returning response",
            ))
        })
        .await
        .map_err(|_| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_CDP_WS_TIMEOUT",
                "timed out waiting for CDP response",
            )
        })??;

        let _ = ws.close(None).await;
        Ok(response)
    }
}

fn build_http_client() -> Result<reqwest::Client, BrowserBackendError> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(CDP_HTTP_TIMEOUT)
        .build()
        .map_err(|err| {
            BrowserBackendError::new(
                ErrorCode::Io,
                "BROWSER_HTTP_CLIENT_INIT",
                format!("failed creating CDP HTTP client: {err}"),
            )
        })
}

async fn spawn_isolated_chromium(
    config: &IsolatedChromiumConfig,
) -> Result<ManagedChromiumProcess, BrowserBackendError> {
    let (profile_dir, downloads_dir) = config.validate()?;
    std::fs::create_dir_all(&profile_dir).map_err(|err| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_PROFILE_CREATE_FAILED",
            format!("failed creating isolated Chromium profile directory: {err}"),
        )
    })?;
    std::fs::create_dir_all(&downloads_dir).map_err(|err| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_DOWNLOADS_CREATE_FAILED",
            format!("failed creating isolated Chromium downloads directory: {err}"),
        )
    })?;

    let bin = resolve_chromium_binary(config.chromium_bin.as_deref()).ok_or_else(|| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_CHROMIUM_NOT_FOUND",
            "no isolated Chromium/Chrome executable found on host",
        )
        .with_remediation(
            "Install Chromium/Chrome or set ALAN_BROWSERFS_CHROMIUM_BIN / ALAN_BROWSERFS_CDP_URL.",
        )
    })?;

    let mut cmd = Command::new(&bin);
    cmd.env_remove(super::act::BROWSER_HOST_CONFIRM_KEY_ENV)
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg("--remote-debugging-port=0")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-sync")
        .arg("--disable-background-networking")
        .arg("--disable-default-apps")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if config.headless {
        cmd.arg("--headless=new");
    }

    let mut child = cmd.spawn().map_err(|err| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_CHROMIUM_SPAWN_FAILED",
            format!("failed launching isolated Chromium: {err}"),
        )
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_CHROMIUM_STDERR_MISSING",
            "isolated Chromium process missing stderr pipe",
        )
    })?;

    let (ws_line, mut lines) = tokio::time::timeout(CHROMIUM_STARTUP_TIMEOUT, async {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(ws_pos) = line.find("ws://127.0.0.1:") {
                let candidate = line[ws_pos..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim();
                if let Ok(parsed) = validate_loopback_endpoint_url(candidate)
                    && let Some(port) = parsed.port()
                {
                    return Ok((format!("http://127.0.0.1:{port}"), lines));
                }
            }
        }
        Err(BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_CHROMIUM_NO_CDP_PORT",
            "isolated Chromium exited before reporting a loopback CDP port",
        ))
    })
    .await
    .map_err(|_| {
        let _ = child.start_kill();
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_CHROMIUM_STARTUP_TIMEOUT",
            "timed out waiting for isolated Chromium CDP port",
        )
    })??;

    // Keep draining Chromium stderr so the browser child never terminates on SIGPIPE.
    tokio::spawn(async move { while matches!(lines.next_line().await, Ok(Some(_))) {} });

    Ok(ManagedChromiumProcess {
        endpoint_base_url: ws_line,
        child: Some(child),
    })
}

/// Locate a Chromium/Chrome executable without touching any primary user profile directory.
pub fn resolve_chromium_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    const CANDIDATES: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
    ];
    CANDIDATES
        .iter()
        .map(Path::new)
        .find(|p| p.is_file())
        .map(Path::to_path_buf)
}

fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Environment variables forwarded from Host into the confined `browser-fileserver` process
/// when explicitly configured by the operator.
pub const BROWSER_FORWARDED_ENV_VARS: &[&str] = &[
    "ALAN_BROWSERFS_CDP_URL",
    "ALAN_BROWSERFS_HEADLESS",
    "ALAN_BROWSERFS_PRIMARY_BRIDGE_ENABLED",
    "ALAN_BROWSERFS_PRIMARY_BRIDGE_URL",
    "ALAN_BROWSERFS_PRIMARY_BRIDGE_DOMAINS",
    "ALAN_BROWSERFS_PRIMARY_BRIDGE_TABS",
    "ALAN_BROWSERFS_PRIMARY_BRIDGE_ALLOW_MUTATIONS",
];

/// Determine whether a Linux host without an active display server should default the confined
/// `browser-fileserver` to headless mode when the operator has not explicitly set
/// `ALAN_BROWSERFS_HEADLESS`.
pub(crate) fn resolve_default_headless_env(
    is_linux: bool,
    explicit_headless: Option<&str>,
    display: Option<&str>,
    wayland_display: Option<&str>,
) -> Option<&'static str> {
    if explicit_headless.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    let has_display = display.is_some_and(|v| !v.trim().is_empty())
        || wayland_display.is_some_and(|v| !v.trim().is_empty());
    (is_linux && !has_display).then_some("1")
}

/// Resolve, create on the Host, and re-validate isolated browser storage dirs before confinement
/// so Linux Landlock and macOS Seatbelt both receive existing canonicalized RW roots on first run.
pub fn prepare_browser_storage_dirs(
    profile_override: Option<&str>,
    downloads_override: Option<&str>,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Result<(PathBuf, PathBuf), BrowserBackendError> {
    let (raw_profile, raw_downloads) =
        resolve_browser_storage_dirs(profile_override, downloads_override, home, xdg_data_home)?;
    std::fs::create_dir_all(&raw_profile).map_err(|err| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_PROFILE_CREATE_FAILED",
            format!("failed creating isolated browser profile dir: {err}"),
        )
    })?;
    std::fs::create_dir_all(&raw_downloads).map_err(|err| {
        BrowserBackendError::new(
            ErrorCode::Io,
            "BROWSER_DOWNLOADS_CREATE_FAILED",
            format!("failed creating isolated browser downloads dir: {err}"),
        )
    })?;
    Ok((
        validate_isolated_profile_dir(&raw_profile)?,
        validate_isolated_profile_dir(&raw_downloads)?,
    ))
}

/// Resolve and pre-create isolated storage dirs from Host environment for `browser-fileserver`.
pub fn prepare_browser_storage_dirs_from_env() -> Result<(PathBuf, PathBuf), BrowserBackendError> {
    let profile_override = std::env::var("ALAN_BROWSERFS_PROFILE_DIR").ok();
    let downloads_override = std::env::var("ALAN_BROWSERFS_DOWNLOADS_DIR").ok();
    let home = std::env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    prepare_browser_storage_dirs(
        profile_override.as_deref(),
        downloads_override.as_deref(),
        home.as_deref(),
        xdg_data_home.as_deref(),
    )
}

/// Populate confined Host mounts and forwarded env vars for the `browser-fileserver` package.
pub(crate) fn configure_browser_fileserver_grant(
    host_mounts: &mut Vec<alan_agent_engine::tools::SandboxHostMount>,
    runtime_env: &mut std::collections::BTreeMap<String, String>,
) {
    use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount};

    let mut push_unique = |ns: &str, path: PathBuf, access: ReifiedMountAccess| {
        let dir = std::fs::canonicalize(&path).unwrap_or(path);
        if !dir.is_dir() || matches!(dir.to_str(), Some("/" | "/bin" | "/usr/bin")) {
            return;
        }
        if host_mounts.iter().any(|existing| existing.host_path == dir) {
            return;
        }
        host_mounts.push(SandboxHostMount {
            namespace_path: PathBuf::from(ns),
            host_path: dir,
            access,
        });
    };

    if let Ok((profile, downloads)) = prepare_browser_storage_dirs_from_env() {
        runtime_env.insert(
            "ALAN_BROWSERFS_PROFILE_DIR".into(),
            profile.display().to_string(),
        );
        runtime_env.insert(
            "ALAN_BROWSERFS_DOWNLOADS_DIR".into(),
            downloads.display().to_string(),
        );
        push_unique(
            "/host/browser-profile",
            profile,
            ReifiedMountAccess::ReadWrite,
        );
        push_unique(
            "/host/browser-downloads",
            downloads,
            ReifiedMountAccess::ReadWrite,
        );
    }
    if let Some(bin) = std::env::var("ALAN_BROWSERFS_CHROMIUM_BIN")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && !v.contains(['\0', '\n', '\r']))
        .map(PathBuf::from)
    {
        let canonical = std::fs::canonicalize(&bin).unwrap_or(bin);
        runtime_env.insert(
            "ALAN_BROWSERFS_CHROMIUM_BIN".into(),
            canonical.display().to_string(),
        );
        if let Some(parent) = canonical.parent() {
            push_unique(
                "/host/browser-bin",
                parent.to_path_buf(),
                ReifiedMountAccess::ReadOnly,
            );
        }
    }
    for var in BROWSER_FORWARDED_ENV_VARS {
        if let Some(val) = std::env::var(var)
            .ok()
            .filter(|v| !v.is_empty() && !v.contains(['\0', '\n', '\r']))
        {
            runtime_env.insert((*var).to_string(), val);
        }
    }
    if let Some(default_headless) = resolve_default_headless_env(
        cfg!(target_os = "linux"),
        runtime_env
            .get("ALAN_BROWSERFS_HEADLESS")
            .map(String::as_str),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
    ) {
        runtime_env.insert(
            "ALAN_BROWSERFS_HEADLESS".into(),
            default_headless.to_string(),
        );
    }
}
