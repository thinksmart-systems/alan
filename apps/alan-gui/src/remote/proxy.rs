//! CLI bridge and `alan remote proxy` child-process runner for `apps/alan-gui`.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cli_bridge::run_alan_sync;
use crate::companion::bridge::{
    CompanionBridgeCommand, CompanionBridgeEvent, encode_bridge_command, parse_bridge_event_line,
};
use crate::discovery::{Candidate, HostStatus, MIN_CLIENT_PROTOCOL};
#[cfg(test)]
pub(crate) use crate::host_runner::MAX_STDERR_TAIL_BYTES;
pub(crate) use crate::host_runner::spawn_stderr_drain;
use crate::host_runner::{await_exit, cleanup_child_on_drop, resolve_alan_bin};

use super::{PairedPeerDto, RemotePeersReport, RemoteRevokeReport, RemoteStatusReport};

/// Mirror of `alan_os_host::remote_iroh::SleepAssertionStatus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SleepGuardState {
    Active,
    SkippedOnBattery,
    #[default]
    Disabled,
    UnsupportedPlatform,
}

impl SleepGuardState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Awake on AC",
            Self::SkippedOnBattery => "On battery (sleep allowed)",
            Self::Disabled => "Sleep guard off",
            Self::UnsupportedPlatform => "Sleep guard unavailable",
        }
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::SkippedOnBattery => "skipped_on_battery",
            Self::Disabled => "disabled",
            Self::UnsupportedPlatform => "unsupported_platform",
        }
    }

    pub fn is_active(self) -> bool {
        self == Self::Active
    }
}

/// Role explicitly authorized by a single-use pairing token issued from Settings → Remote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PairingRole {
    /// Standard remote peer (least-privilege default).
    #[default]
    Standard,
    /// Alan iOS mobile companion (`owner_mobile`).
    OwnerMobile,
    /// Owner Companion Mac (`owner_companion`).
    OwnerCompanion,
}

impl PairingRole {
    pub const ALL: [Self; 3] = [Self::Standard, Self::OwnerMobile, Self::OwnerCompanion];

    pub fn cli_arg(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::OwnerMobile => "owner-mobile",
            Self::OwnerCompanion => "owner-companion",
        }
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::OwnerMobile => "owner_mobile",
            Self::OwnerCompanion => "owner_companion",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Standard => "Standard Peer",
            Self::OwnerMobile => "Alan iOS",
            Self::OwnerCompanion => "Owner Companion",
        }
    }

    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw.trim() {
            "standard" => Some(Self::Standard),
            "owner_mobile" | "owner-mobile" => Some(Self::OwnerMobile),
            "owner_companion" | "owner-companion" => Some(Self::OwnerCompanion),
            _ => None,
        }
    }
}

/// Short-lived single-use pairing token & vector QR path from `alan remote pair --json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PairingTokenDto {
    pub token: String,
    #[serde(default)]
    pub role: String,
    pub host_node_id: String,
    #[serde(default)]
    pub relay_hint: Option<String>,
    #[serde(default)]
    pub ttl_secs: u64,
    #[serde(default)]
    pub qr_size: usize,
    #[serde(default)]
    pub qr_svg_path: String,
}

impl PairingTokenDto {
    pub fn cli_join_command(&self) -> String {
        if self.role == "owner_companion" {
            format!("alan remote pair --join \"{}\" --companion", self.token)
        } else {
            format!("alan remote pair --join \"{}\"", self.token)
        }
    }

    pub fn is_owner_mobile(&self) -> bool {
        self.role == "owner_mobile"
    }

    pub fn role_label(&self) -> &'static str {
        match self.role.as_str() {
            "owner_mobile" => "Alan iOS · Owner Mobile",
            "owner_companion" => "Owner Companion",
            _ => "Standard Peer",
        }
    }
}

const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const PROXY_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Structured failure from launching `alan remote proxy`, preserving whether the failure
/// means the remote host is offline/unreachable versus an auth/revocation/configuration error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxySpawnFailure {
    pub offline: bool,
    pub reason: String,
}

impl std::fmt::Display for ProxySpawnFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

#[derive(Debug, Deserialize)]
struct RemoteReadyWire {
    #[serde(rename = "type")]
    event_type: String,
    peer_id: String,
    device_label: String,
    lease_id: String,
    entry_pid: u64,
    transport_path: String,
    boot_id: String,
    pid: u32,
    runtime_dir: PathBuf,
    socket: PathBuf,
}

#[derive(Debug, Deserialize)]
struct RemoteErrorWire {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    offline: bool,
    reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRemoteReady {
    pub candidate: Candidate,
    pub peer_id: String,
    pub device_label: String,
    pub lease_id: String,
    pub entry_pid: u64,
    pub transport_path: String,
}

pub fn parse_proxy_ready_line(line: &str) -> Result<ParsedRemoteReady> {
    let wire: RemoteReadyWire =
        serde_json::from_str(line.trim()).context("parse remote_ready JSON")?;
    if wire.event_type != "remote_ready" {
        bail!("unexpected remote proxy event type: {}", wire.event_type);
    }
    let candidate = Candidate {
        runtime_dir: wire.runtime_dir,
        status: HostStatus {
            version: 2,
            local_attachment_protocol_version: MIN_CLIENT_PROTOCOL,
            boot_id: wire.boot_id,
            pid: wire.pid,
            owner_kind: "remote_proxy".to_string(),
            readiness: "ready".to_string(),
            socket: wire.socket,
        },
    };
    Ok(ParsedRemoteReady {
        candidate,
        peer_id: wire.peer_id,
        device_label: wire.device_label,
        lease_id: wire.lease_id,
        entry_pid: wire.entry_pid,
        transport_path: wire.transport_path,
    })
}

pub fn parse_proxy_error_line(line: &str) -> Option<(bool, String)> {
    let wire: RemoteErrorWire = serde_json::from_str(line.trim()).ok()?;
    (wire.event_type == "remote_error").then_some((wire.offline, wire.reason))
}

type CompanionListenerSlot = Arc<Mutex<Option<Arc<dyn Fn(CompanionBridgeEvent) + Send + Sync>>>>;

/// Child `alan remote proxy` bridge carrying raw `aP` over Iroh QUIC for one attached remote peer
/// (and optional opt-in Owner Companion `/mnt/term` streams over the same authenticated connection).
pub struct RemoteProxy {
    pub ready: ParsedRemoteReady,
    stdin: Option<ChildStdin>,
    companion_listener: CompanionListenerSlot,
    child: Child,
}

pub(crate) fn build_proxy_args(peer: &str, lease_id: Option<&str>) -> Vec<String> {
    let mut args = vec!["remote".to_string(), "proxy".to_string()];
    if let Some(lease) = lease_id.map(str::trim).filter(|id| !id.is_empty()) {
        args.push(format!("--lease={lease}"));
    }
    args.push("--".to_string());
    args.push(peer.trim().to_string());
    args
}

pub(crate) fn build_issue_pairing_token_args(role: PairingRole) -> Vec<String> {
    vec![
        "remote".to_string(),
        "pair".to_string(),
        "--role".to_string(),
        role.cli_arg().to_string(),
        "--json".to_string(),
    ]
}

pub(crate) fn build_join_peer_args(
    token: &str,
    label: Option<&str>,
    as_companion: bool,
) -> Vec<String> {
    let mut args = vec![
        "remote".to_string(),
        "pair".to_string(),
        format!("--join={}", token.trim()),
        "--json".to_string(),
    ];
    if as_companion {
        args.push("--companion".to_string());
    }
    if let Some(l) = label.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!("--label={l}"));
    }
    args
}

pub(crate) fn build_revoke_peer_args(peer_id: &str) -> Vec<String> {
    vec![
        "remote".to_string(),
        "revoke".to_string(),
        "--json".to_string(),
        "--".to_string(),
        peer_id.trim().to_string(),
    ]
}

impl RemoteProxy {
    pub fn spawn(
        peer: &str,
        lease_id: Option<&str>,
    ) -> std::result::Result<Self, ProxySpawnFailure> {
        let bin = resolve_alan_bin().ok_or_else(|| ProxySpawnFailure {
            offline: false,
            reason: "could not locate `alan` binary beside Alan.app, in ALAN_BIN, or on PATH"
                .into(),
        })?;
        let args = build_proxy_args(peer, lease_id);
        let mut child = Command::new(&bin)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| ProxySpawnFailure {
                offline: false,
                reason: format!("launch `{}` remote proxy: {err}", bin.display()),
            })?;

        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| ProxySpawnFailure {
            offline: false,
            reason: "remote proxy stdout missing".into(),
        })?;
        let stderr = child.stderr.take();

        let capture_stderr = Arc::new(AtomicBool::new(true));
        let (stderr_tail, stderr_thread) = match stderr {
            Some(err_pipe) => spawn_stderr_drain(err_pipe, Arc::clone(&capture_stderr)),
            None => (Arc::new(Mutex::new(Vec::new())), None),
        };

        let (tx, rx) =
            std::sync::mpsc::channel::<std::result::Result<ParsedRemoteReady, ProxySpawnFailure>>();
        let capture_flag = Arc::clone(&capture_stderr);
        let companion_listener: CompanionListenerSlot = Arc::new(Mutex::new(None));
        let listener_for_reader = Arc::clone(&companion_listener);
        std::thread::Builder::new()
            .name("alan-remote-proxy-wait".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let mut sent_ready = false;
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            if !sent_ready {
                                if let Some(handle) = stderr_thread {
                                    let _ = handle.join();
                                }
                                let raw_tail = stderr_tail
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .clone();
                                let err_text = String::from_utf8_lossy(&raw_tail);
                                let (offline, reason) = if err_text.trim().is_empty() {
                                    (true, "remote host is offline or unreachable".to_string())
                                } else {
                                    (false, err_text.trim().to_string())
                                };
                                let _ = tx.send(Err(ProxySpawnFailure { offline, reason }));
                            } else if let Some(cb) = listener_for_reader
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .clone()
                            {
                                cb(CompanionBridgeEvent::CompanionRevoked {
                                    request_id: None,
                                    reason: "transport_disconnected".to_string(),
                                });
                            }
                            break;
                        }
                        Ok(_) => {
                            if !sent_ready {
                                if let Ok(ready) = parse_proxy_ready_line(&line) {
                                    capture_flag.store(false, Ordering::Relaxed);
                                    sent_ready = true;
                                    let _ = tx.send(Ok(ready));
                                    continue;
                                }
                                if let Some((offline, reason)) = parse_proxy_error_line(&line) {
                                    capture_flag.store(false, Ordering::Relaxed);
                                    let _ = tx.send(Err(ProxySpawnFailure { offline, reason }));
                                    break;
                                }
                            } else if let Some(event) = parse_bridge_event_line(&line)
                                && let Some(cb) = listener_for_reader
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .clone()
                            {
                                cb(event);
                            }
                        }
                        Err(err) => {
                            capture_flag.store(false, Ordering::Relaxed);
                            if !sent_ready {
                                let _ = tx.send(Err(ProxySpawnFailure {
                                    offline: false,
                                    reason: format!("read remote proxy stdout: {err}"),
                                }));
                            } else if let Some(cb) = listener_for_reader
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .clone()
                            {
                                cb(CompanionBridgeEvent::CompanionRevoked {
                                    request_id: None,
                                    reason: "transport_disconnected".to_string(),
                                });
                            }
                            break;
                        }
                    }
                }
            })
            .ok();

        let ready = match rx.recv_timeout(PROXY_CONNECT_TIMEOUT) {
            Ok(Ok(parsed)) => parsed,
            Ok(Err(err)) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                return Err(err);
            }
            Err(_) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                return Err(ProxySpawnFailure {
                    offline: true,
                    reason: format!(
                        "remote host unreachable (timed out after {}s)",
                        PROXY_CONNECT_TIMEOUT.as_secs()
                    ),
                });
            }
        };

        Ok(Self {
            ready,
            stdin,
            companion_listener,
            child,
        })
    }

    /// Register or clear the listener receiving Owner Companion `/mnt/term` events emitted
    /// over this remote proxy's stdout channel.
    pub fn set_companion_listener(
        &mut self,
        listener: Option<Arc<dyn Fn(CompanionBridgeEvent) + Send + Sync>>,
    ) {
        *self
            .companion_listener
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = listener;
    }

    /// Forward an Owner Companion `/mnt/term` JSONL control command over this active Iroh proxy.
    pub fn send_companion_command(&mut self, cmd: &CompanionBridgeCommand) -> Result<()> {
        let line = encode_bridge_command(cmd)?;
        let Some(stdin) = self.stdin.as_mut() else {
            bail!("remote proxy stdin is closed");
        };
        stdin
            .write_all(line.as_bytes())
            .context("write companion command to remote proxy")?;
        stdin
            .flush()
            .context("flush companion command to remote proxy")?;
        Ok(())
    }

    pub fn shutdown(mut self, deadline: Instant) -> Result<()> {
        drop(self.stdin.take());
        await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        )
        .with_context(|| format!("Remote peer {}", self.ready.device_label))
    }

    #[cfg(test)]
    pub(crate) fn from_test_child(ready: ParsedRemoteReady, child: Child) -> Self {
        let mut child = child;
        let stdin = child.stdin.take();
        Self {
            ready,
            stdin,
            companion_listener: Arc::new(Mutex::new(None)),
            child,
        }
    }
}

impl Drop for RemoteProxy {
    fn drop(&mut self) {
        cleanup_child_on_drop(&mut self.stdin, &mut self.child);
    }
}

pub fn fetch_remote_status_sync() -> Result<RemoteStatusReport> {
    let raw = run_alan_sync(&["remote", "status", "--json"])?;
    serde_json::from_str(&raw).context("decode `alan remote status --json`")
}

pub fn fetch_remote_peers_sync() -> Result<RemotePeersReport> {
    let raw = run_alan_sync(&["remote", "peers", "--json"])?;
    serde_json::from_str(&raw).context("decode `alan remote peers --json`")
}

pub fn set_remote_reachability_sync(enabled: bool) -> Result<RemoteStatusReport> {
    let sub = if enabled { "enable" } else { "disable" };
    let raw = run_alan_sync(&["remote", sub, "--json"])?;
    serde_json::from_str(&raw).with_context(|| format!("decode `alan remote {sub} --json`"))
}

pub fn issue_pairing_token_sync(role: PairingRole) -> Result<PairingTokenDto> {
    let args = build_issue_pairing_token_args(role);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let raw = run_alan_sync(&refs)?;
    serde_json::from_str(&raw).context("decode `alan remote pair --json`")
}

pub fn join_remote_peer_sync(
    token: &str,
    label: Option<&str>,
    as_companion: bool,
) -> Result<PairedPeerDto> {
    let args = build_join_peer_args(token, label, as_companion);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let raw = run_alan_sync(&refs)?;
    serde_json::from_str(&raw).context("decode `alan remote pair --join --json`")
}

pub fn revoke_remote_peer_sync(peer_id: &str) -> Result<RemoteRevokeReport> {
    let args = build_revoke_peer_args(peer_id);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let raw = run_alan_sync(&refs)?;
    serde_json::from_str(&raw).context("decode `alan remote revoke --json`")
}

pub(crate) fn shutdown_proxies(proxies: Vec<RemoteProxy>) {
    let deadline = Instant::now() + PROXY_SHUTDOWN_TIMEOUT;
    for proxy in proxies {
        let _ = proxy.shutdown(deadline);
    }
}
