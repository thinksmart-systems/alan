//! JSONL bridge protocol and local child-process runner for Primary-Mac Companion `/mnt/term`.
//!
//! Keeps `apps/alan-gui` dependency-light (linking ONLY `alan-ap`, `alan-shell`, and
//! `alan-agent-protocol`):
//! - For local Unix socket attachments (canonical Host / Phase B Local VM), spawns hidden
//!   `alan remote companion-bridge --runtime-dir <dir>` and communicates over stdin/stdout JSONL.
//! - For remote ADR-0072 Iroh QUIC attachments, reuses the exact same JSONL protocol over
//!   the active `RemoteProxy`'s stdin/stdout (sharing the existing authenticated `alan/ap/1`
//!   QUIC connection and `lease_id`).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::host_runner::{await_exit, resolve_alan_bin};
use crate::remote::spawn_stderr_drain;

use super::platform::{PresenceOverlayController, SystemRevocationEvent, SystemRevocationGuard};
use super::{CompanionOverlayState, CompanionTier, CompanionTransport};

const BRIDGE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// TCC boolean flags forwarded to `CompanionTermFs` on activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeTccPayload {
    pub screen_recording: bool,
    pub accessibility: bool,
}

/// Optional selection snapshot payload for `/mnt/term/selection`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeSelectionPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_window_title: Option<String>,
    pub captured_at: String,
}

impl BridgeSelectionPayload {
    pub fn from_selection(sel: super::platform::SelectionPayload, captured_at: String) -> Self {
        Self {
            clipboard_text: sel.clipboard_text,
            active_selection: sel.active_selection,
            source_app: sel.source_app,
            source_window_title: sel.source_window_title,
            captured_at,
        }
    }
}

/// Outbound JSONL command sent from `Alan.app` to `alan remote companion-bridge` or `alan remote proxy`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CompanionBridgeCommand {
    CompanionActivate {
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        tier: String,
        idle_timeout_secs: u64,
        allow_apps: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        device_label: Option<String>,
        tcc: BridgeTccPayload,
        overlay_connected: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        overlay_owner_pid: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        selection: Option<BridgeSelectionPayload>,
    },
    CompanionSetOverlayWindow {
        #[serde(skip_serializing_if = "Option::is_none")]
        owner_pid: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        window_id: Option<u64>,
    },
    CompanionOverlayAck {
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        generation: u64,
        displayed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        owner_pid: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        window_id: Option<u64>,
    },
    CompanionTouchActivity,
    CompanionAllowApp {
        app_id: String,
    },
    CompanionDisallowApp {
        app_id: String,
    },
    CompanionSetSelection {
        #[serde(skip_serializing_if = "Option::is_none")]
        clipboard_text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        active_selection: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_app: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_window_title: Option<String>,
    },
    CompanionRevoke {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BridgePointWire {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BridgeOverlayWire {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub click_through: bool,
    #[serde(default)]
    pub suspended_for_secure_input: bool,
    #[serde(default)]
    pub active_app_id: Option<String>,
    #[serde(default)]
    pub active_action: Option<String>,
    #[serde(default)]
    pub cursor_target: Option<BridgePointWire>,
    #[serde(default)]
    pub generation: u64,
}

fn default_true() -> bool {
    true
}

impl From<BridgeOverlayWire> for CompanionOverlayState {
    fn from(wire: BridgeOverlayWire) -> Self {
        Self {
            enabled: wire.enabled,
            visible: wire.visible,
            click_through: true,
            suspended_for_secure_input: wire.suspended_for_secure_input,
            active_app_id: wire.active_app_id,
            active_action: wire.active_action,
            cursor_target: wire.cursor_target.map(|pt| (pt.x, pt.y)),
            generation: wire.generation,
        }
    }
}

/// Inbound JSONL event emitted by `alan remote companion-bridge` or `alan remote proxy`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompanionBridgeEvent {
    CompanionReady {
        #[serde(default)]
        request_id: Option<u64>,
        session_id: String,
        tier: String,
        transport: String,
        lease_expires_at: String,
        idle_timeout_secs: u64,
        #[serde(default)]
        allowlisted_apps: Vec<String>,
    },
    CompanionRefreshed {
        #[serde(default)]
        request_id: Option<u64>,
        session_id: String,
        lease_expires_at: String,
    },
    CompanionAllowlist {
        #[serde(default)]
        request_id: Option<u64>,
        #[serde(default)]
        allowlisted_apps: Vec<String>,
    },
    CompanionOverlay {
        #[serde(default)]
        request_id: Option<u64>,
        overlay: BridgeOverlayWire,
    },
    CompanionRevoked {
        #[serde(default)]
        request_id: Option<u64>,
        reason: String,
    },
    CompanionError {
        #[serde(default)]
        request_id: Option<u64>,
        reason: String,
    },
}

impl CompanionBridgeEvent {
    /// Optional activation `request_id` echoed by the bridge to correlate events with their
    /// originating activation across rapid remote toggle-off -> toggle-on cycles.
    pub fn request_id(&self) -> Option<u64> {
        match self {
            Self::CompanionReady { request_id, .. }
            | Self::CompanionRefreshed { request_id, .. }
            | Self::CompanionAllowlist { request_id, .. }
            | Self::CompanionOverlay { request_id, .. }
            | Self::CompanionRevoked { request_id, .. }
            | Self::CompanionError { request_id, .. } => *request_id,
        }
    }
}

/// Encode one [`CompanionBridgeCommand`] as a single LF-terminated JSON line.
pub fn encode_bridge_command(cmd: &CompanionBridgeCommand) -> Result<String> {
    let mut line = serde_json::to_string(cmd).context("encode companion bridge command")?;
    line.push('\n');
    Ok(line)
}

/// Parse one stdout JSON line if it is a `companion_*` event (ignoring unrelated proxy lines).
pub fn parse_bridge_event_line(line: &str) -> Option<CompanionBridgeEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<CompanionBridgeEvent>(trimmed).ok()
}

/// Parse tier wire string from `CompanionReady` (`"tier1_read_only"` / `"tier1"` / `"tier2_interactive"` / `"tier2"`).
pub fn parse_bridge_tier(raw: &str) -> CompanionTier {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tier2" | "tier2_interactive" => CompanionTier::Tier2Interactive,
        "tier1" | "tier1_read_only" => CompanionTier::Tier1ReadOnly,
        _ => CompanionTier::Off,
    }
}

/// Live local child process running `alan remote companion-bridge --runtime-dir <dir>`.
pub struct LocalCompanionBridge {
    runtime_dir: PathBuf,
    generation: Arc<AtomicU64>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Child,
}

impl LocalCompanionBridge {
    pub fn spawn(
        runtime_dir: &Path,
        initial_generation: u64,
        on_event: Arc<dyn Fn(u64, CompanionBridgeEvent) + Send + Sync>,
    ) -> Result<Self> {
        let bin = resolve_alan_bin().ok_or_else(|| {
            anyhow::anyhow!(
                "could not locate `alan` binary beside Alan.app, in ALAN_BIN, or on PATH"
            )
        })?;
        let mut child = Command::new(&bin)
            .args([
                "remote",
                "companion-bridge",
                "--runtime-dir",
                &runtime_dir.display().to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("launch `{}` companion bridge", bin.display()))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("companion bridge stdin missing"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("companion bridge stdout missing"))?;
        let stderr = child.stderr.take();

        let capture_stderr = Arc::new(AtomicBool::new(false));
        if let Some(err_pipe) = stderr {
            let _ = spawn_stderr_drain(err_pipe, capture_stderr);
        }

        let generation = Arc::new(AtomicU64::new(initial_generation));
        let gen_reader = Arc::clone(&generation);
        let _ = std::thread::Builder::new()
            .name("alan-companion-bridge-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => {
                            let cur_gen = gen_reader.load(Ordering::Acquire);
                            on_event(
                                cur_gen,
                                CompanionBridgeEvent::CompanionRevoked {
                                    request_id: None,
                                    reason: "transport_disconnected".to_string(),
                                },
                            );
                            break;
                        }
                        Ok(_) => {
                            if let Some(event) = parse_bridge_event_line(&line) {
                                let cur_gen = gen_reader.load(Ordering::Acquire);
                                on_event(cur_gen, event);
                            }
                        }
                    }
                }
            });

        Ok(Self {
            runtime_dir: runtime_dir.to_path_buf(),
            generation,
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child,
        })
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn set_generation(&self, generation: u64) {
        self.generation.store(generation, Ordering::Release);
    }

    pub fn send_command(&self, cmd: &CompanionBridgeCommand) -> Result<()> {
        let line = encode_bridge_command(cmd)?;
        let mut guard = self
            .stdin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(stdin) = guard.as_mut() else {
            bail!("local companion bridge stdin is closed");
        };
        stdin
            .write_all(line.as_bytes())
            .context("write local companion bridge command")?;
        stdin
            .flush()
            .context("flush local companion bridge command")?;
        Ok(())
    }

    pub fn shutdown(mut self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        let deadline = Instant::now() + BRIDGE_SHUTDOWN_TIMEOUT;
        let _ = await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        );
    }

    #[cfg(test)]
    pub(crate) fn from_test_child(runtime_dir: PathBuf, mut child: Child) -> Self {
        let stdin = child.stdin.take();
        Self {
            runtime_dir,
            generation: Arc::new(AtomicU64::new(1)),
            stdin: Arc::new(Mutex::new(stdin)),
            child,
        }
    }
}

impl Drop for LocalCompanionBridge {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) enum CompanionInbound {
    BridgeEvent {
        generation: u64,
        event: CompanionBridgeEvent,
    },
    SystemRevocation(SystemRevocationEvent),
    OverlayWindowChanged(Option<u64>),
    OverlayAckReady {
        generation: u64,
        overlay_generation: u64,
        displayed: bool,
        window_id: Option<u64>,
    },
}

pub(super) enum ActiveBridge {
    Local(LocalCompanionBridge),
    Remote { boot_id: String },
}

/// Non-reactive runtime resources owned by `Store` for Companion mode.
/// Unconditionally cleans up bridges, lock monitors, and native overlays on shutdown/drop.
#[derive(Default)]
pub struct CompanionRuntimeHandles {
    pub(super) active_generation: u64,
    pub(super) active_bridge: Option<ActiveBridge>,
    pub(super) pending_transport: Option<CompanionTransport>,
    pub(super) overlay: PresenceOverlayController,
    pub(super) lock_guard: Option<SystemRevocationGuard>,
    pub(super) inbound_tx: Option<tokio::sync::mpsc::UnboundedSender<CompanionInbound>>,
    pub(super) last_clipboard: Option<String>,
    pub(super) last_active_selection: Option<String>,
    pub(super) last_pasteboard_change_count: Option<isize>,
    pub(super) installed: bool,
    #[cfg(test)]
    pub(super) test_sent_commands: Vec<CompanionBridgeCommand>,
}

impl CompanionRuntimeHandles {
    pub(super) fn take_local_bridge(&mut self) -> Option<LocalCompanionBridge> {
        match self.active_bridge.take() {
            Some(ActiveBridge::Local(bridge)) => Some(bridge),
            Some(other @ ActiveBridge::Remote { .. }) => {
                self.active_bridge = Some(other);
                None
            }
            None => None,
        }
    }

    pub(super) fn reset_for_teardown(&mut self, clear_lock_guard: bool) -> Option<ActiveBridge> {
        self.active_generation = self.active_generation.saturating_add(1);
        if clear_lock_guard {
            self.lock_guard = None;
        }
        self.pending_transport = None;
        self.last_clipboard = None;
        self.last_active_selection = None;
        self.last_pasteboard_change_count = None;
        self.overlay.hide_and_close();
        self.active_bridge.take()
    }

    pub(super) fn poll_selection(
        &mut self,
        secure_input: bool,
        reset_change_count: bool,
    ) -> Option<super::platform::SelectionPayload> {
        if reset_change_count {
            self.last_pasteboard_change_count = None;
        }
        super::platform::read_selection_snapshot(
            secure_input,
            &mut self.last_pasteboard_change_count,
        )
    }

    pub(super) fn seed_selection(&mut self, sel: Option<&BridgeSelectionPayload>) {
        self.last_clipboard = sel.and_then(|s| s.clipboard_text.clone());
        self.last_active_selection = sel.and_then(|s| s.active_selection.clone());
    }

    pub(super) fn record_selection_if_changed(
        &mut self,
        clipboard: &Option<String>,
        active_selection: &Option<String>,
    ) -> bool {
        if &self.last_clipboard == clipboard && &self.last_active_selection == active_selection {
            return false;
        }
        self.last_clipboard = clipboard.clone();
        self.last_active_selection = active_selection.clone();
        true
    }

    pub(super) fn is_event_current(&self, generation: u64, event: &CompanionBridgeEvent) -> bool {
        self.active_generation == generation
            && event
                .request_id()
                .is_none_or(|rid| rid == self.active_generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Store;
    use nsh_core::prelude::view;

    #[cfg(unix)]
    #[test]
    fn shutdown_companion_offloads_local_bridge_via_stopping_without_blocking_ui() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let _guard = rt.enter();
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));

        let child = Command::new("/bin/sh")
            .args(["-c", "cat >/dev/null"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("spawn companion bridge fixture");
        let bridge = LocalCompanionBridge::from_test_child(PathBuf::from("/tmp/alan-comp"), child);

        harness.with_agent(move |_| {
            store.companion_runtime.with(|rt| {
                rt.active_bridge = Some(ActiveBridge::Local(bridge));
            });
            store.shutdown_companion();
            assert_eq!(
                store.stopping.get_untracked(),
                1,
                "shutdown_companion must offload local.shutdown() tracked by self.stopping"
            );
            assert!(store.shutdown_pending());
        });

        for _ in 0..80 {
            harness.flush_tasks();
            if harness.with_agent(move |_| store.stopping.get_untracked() == 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        harness.with_agent(move |_| {
            assert_eq!(store.stopping.get_untracked(), 0);
            assert!(!store.shutdown_pending());
        });
    }
}
