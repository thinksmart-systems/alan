//! CLI bridge and `alan remote proxy` child-process runner for `apps/alan-gui`.

use std::io::{BufRead, BufReader, Read, Write};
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
use crate::host_runner::{await_exit, resolve_alan_bin};

use super::{
    PairedPeerDto, PairingTokenDto, RemotePeersReport, RemoteRevokeReport, RemoteStatusReport,
};

const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const PROXY_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_STDERR_TAIL_BYTES: usize = 4 * 1024;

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

/// Continuously drain a child's `stderr` reader in a background thread so OS pipe buffers
/// never fill and deadlock long-lived proxy sessions. While `capture_tail` is true, keeps
/// a bounded tail (up to `MAX_STDERR_TAIL_BYTES`) for pre-ready diagnostics; once flipped
/// false, discards all subsequent bytes cleanly until EOF.
pub(crate) fn spawn_stderr_drain<R: Read + Send + 'static>(
    mut reader: R,
    capture_tail: Arc<AtomicBool>,
) -> (Arc<Mutex<Vec<u8>>>, Option<std::thread::JoinHandle<()>>) {
    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let tail_writer = Arc::clone(&tail);
    let handle = std::thread::Builder::new()
        .name("alan-remote-proxy-stderr".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if capture_tail.load(Ordering::Relaxed) {
                            let mut guard = tail_writer
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            let slice = &buf[..n];
                            if slice.len() >= MAX_STDERR_TAIL_BYTES {
                                guard.clear();
                                guard.extend_from_slice(
                                    &slice[slice.len() - MAX_STDERR_TAIL_BYTES..],
                                );
                            } else {
                                let overflow = (guard.len() + slice.len())
                                    .saturating_sub(MAX_STDERR_TAIL_BYTES);
                                if overflow > 0 {
                                    guard.drain(..overflow);
                                }
                                guard.extend_from_slice(slice);
                            }
                        }
                    }
                }
            }
        })
        .ok();
    (tail, handle)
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
        let mut args = vec!["remote".to_string(), "proxy".to_string(), peer.to_string()];
        if let Some(lease) = lease_id.filter(|id| !id.trim().is_empty()) {
            args.push("--lease".to_string());
            args.push(lease.to_string());
        }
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

        let stdin = child.stdin.take();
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
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
            Err(_) => {
                capture_stderr.store(false, Ordering::Relaxed);
                let _ = child.kill();
                let _ = child.wait();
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

pub fn issue_pairing_token_sync() -> Result<PairingTokenDto> {
    let raw = run_alan_sync(&["remote", "pair", "--json"])?;
    serde_json::from_str(&raw).context("decode `alan remote pair --json`")
}

pub fn join_remote_peer_sync(
    token: &str,
    label: Option<&str>,
    as_companion: bool,
) -> Result<PairedPeerDto> {
    let mut args = vec!["remote", "pair", "--join", token.trim(), "--json"];
    if as_companion {
        args.push("--companion");
    }
    let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
    if let Some(l) = clean_label {
        args.push("--label");
        args.push(l);
    }
    let raw = run_alan_sync(&args)?;
    serde_json::from_str(&raw).context("decode `alan remote pair --join --json`")
}

pub fn revoke_remote_peer_sync(peer_id: &str) -> Result<RemoteRevokeReport> {
    let raw = run_alan_sync(&["remote", "revoke", peer_id.trim(), "--json"])?;
    serde_json::from_str(&raw).context("decode `alan remote revoke --json`")
}

pub(crate) fn shutdown_proxies(proxies: Vec<RemoteProxy>) {
    let deadline = Instant::now() + PROXY_SHUTDOWN_TIMEOUT;
    for proxy in proxies {
        let _ = proxy.shutdown(deadline);
    }
}
