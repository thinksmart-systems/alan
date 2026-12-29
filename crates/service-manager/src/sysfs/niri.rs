//! `niri` IPC adapter (`NiriCompositorBackend`) and multi-socket `aP` exporter
//! (`AlanSysCompositorService`) backing `/srv/sys-{win,security,input,clipboard,display}`.
//!
//! Speaks `niri`'s line-delimited JSON Unix-socket IPC (`$NIRI_SOCKET`) with strict wall-clock
//! timeouts and fail-closed capability reporting: under generic Wayland `niri`, `secure_input`
//! is always [`SecureInputState::Unverifiable`], `native_overlay_supported = false`, and
//! `virtual_seat_supported = false`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, export_file_server};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use super::compositor::{
    ClipboardControlCommand, CompositorDomainServers, DisplayControlCommand, InputControlCommand,
    SecurityControlCommand, SysCompositorBackend, WinControlCommand,
};
use super::{
    ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecureInputState, SecurityStatus, SysDomain, SysEventLog, SysIdleSource,
    SysMountPolicy, WinStatus, WindowMeta, WindowRect,
};

const NIRI_IPC_TIMEOUT: Duration = Duration::from_secs(2);
const NIRI_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const NIRI_SECURE_INPUT_REASON: &str = "generic_wayland_no_text_input_attestation";

/// Configuration for [`NiriCompositorBackend`].
#[derive(Debug, Clone, Default)]
pub struct NiriCompositorConfig {
    /// Path to `niri`'s Unix IPC socket (usually `$NIRI_SOCKET`).
    pub niri_socket: Option<PathBuf>,
}

struct NiriState {
    backend_connected: bool,
    win_gen: u64,
    sec_gen: u64,
    input_gen: u64,
    clip_gen: u64,
    display_gen: u64,
    windows: BTreeMap<String, WindowMeta>,
    privacy_overrides: BTreeMap<String, PrivacyShieldMode>,
    lock_state: LockState,
    overlay: OverlayRuntimeState,
    idle_secs: Option<f64>,
    idle_source: SysIdleSource,
    clipboard_change_count: u64,
    clipboard_text: Option<String>,
    clipboard_primary: Option<String>,
    clipboard_sensitive: bool,
    clipboard_source_app: Option<String>,
    outputs: BTreeMap<String, DisplayOutputMeta>,
    primary_output: Option<String>,
}

impl Default for NiriState {
    fn default() -> Self {
        Self {
            backend_connected: false,
            win_gen: 1,
            sec_gen: 1,
            input_gen: 1,
            clip_gen: 1,
            display_gen: 1,
            windows: BTreeMap::new(),
            privacy_overrides: BTreeMap::new(),
            lock_state: LockState::Unlocked,
            overlay: OverlayRuntimeState {
                visible: false,
                click_through: true,
                ..OverlayRuntimeState::default()
            },
            idle_secs: None,
            idle_source: SysIdleSource::Unavailable,
            clipboard_change_count: 0,
            clipboard_text: None,
            clipboard_primary: None,
            clipboard_sensitive: false,
            clipboard_source_app: None,
            outputs: BTreeMap::new(),
            primary_output: None,
        }
    }
}

/// Step 2 `niri` adapter implementing [`SysCompositorBackend`].
pub struct NiriCompositorBackend {
    niri_socket: Option<PathBuf>,
    state: Mutex<NiriState>,
    win_events: SysEventLog,
    sec_events: SysEventLog,
    input_events: SysEventLog,
    clip_events: SysEventLog,
    display_events: SysEventLog,
}

impl NiriCompositorBackend {
    pub fn new(config: NiriCompositorConfig) -> Self {
        Self {
            niri_socket: config.niri_socket,
            state: Mutex::new(NiriState::default()),
            win_events: SysEventLog::new(SysDomain::Win),
            sec_events: SysEventLog::new(SysDomain::Security),
            input_events: SysEventLog::new(SysDomain::Input),
            clip_events: SysEventLog::new(SysDomain::Clipboard),
            display_events: SysEventLog::new(SysDomain::Display),
        }
    }

    /// Update external session lock/sleep state (e.g. from `logind`) and emit a security event.
    pub async fn set_lock_state(&self, lock_state: LockState) {
        let mut st = self.state.lock().await;
        if st.lock_state != lock_state {
            st.lock_state = lock_state;
            st.sec_gen = st.sec_gen.saturating_add(1);
            drop(st);
            self.sec_events
                .emit("lock_changed", json!({ "lock_state": lock_state.as_str() }));
        }
    }

    /// Update observed idle duration and provenance (e.g. from `ext-idle-notify` / `logind`).
    pub async fn set_idle_sample(&self, idle_secs: Option<f64>, idle_source: SysIdleSource) {
        let mut st = self.state.lock().await;
        st.idle_secs = idle_secs;
        st.idle_source = idle_source;
        st.input_gen = st.input_gen.saturating_add(1);
    }

    /// Update observed clipboard contents and sensitivity flag, emitting metadata-only events.
    pub async fn update_clipboard_observation(
        &self,
        text: Option<String>,
        primary: Option<String>,
        source_app: Option<String>,
        sensitive_hint: bool,
    ) {
        let (change_count, sensitive) = {
            let mut st = self.state.lock().await;
            st.clipboard_change_count = st.clipboard_change_count.saturating_add(1);
            st.clip_gen = st.clip_gen.saturating_add(1);
            st.clipboard_sensitive = sensitive_hint;
            st.clipboard_source_app = source_app;
            if sensitive_hint {
                st.clipboard_text = None;
                st.clipboard_primary = None;
            } else {
                st.clipboard_text = text;
                st.clipboard_primary = primary;
            }
            (st.clipboard_change_count, st.clipboard_sensitive)
        };
        self.clip_events.emit(
            "clipboard_changed",
            json!({
                "change_count": change_count,
                "sensitive_hint": sensitive,
            }),
        );
    }

    /// Perform one bounded IPC refresh of windows and outputs from `$NIRI_SOCKET`.
    pub async fn refresh_from_niri(&self) -> Result<(), ErrorCode> {
        let Some(socket_path) = self.niri_socket.as_deref() else {
            self.state.lock().await.backend_connected = false;
            return Err(ErrorCode::Io);
        };
        let win_reply = match niri_ipc_request(socket_path, "\"Windows\"").await {
            Ok(val) => val,
            Err(code) => {
                let mut st = self.state.lock().await;
                st.backend_connected = false;
                st.windows.clear();
                return Err(code);
            }
        };
        let out_reply = match niri_ipc_request(socket_path, "\"Outputs\"").await {
            Ok(val) => val,
            Err(code) => {
                let mut st = self.state.lock().await;
                st.backend_connected = false;
                st.outputs.clear();
                st.primary_output = None;
                return Err(code);
            }
        };

        let parsed_windows = parse_niri_windows_reply(&win_reply)?;
        let parsed_outputs = parse_niri_outputs_reply(&out_reply)?;

        let (opened, closed, new_focus) = {
            let mut st = self.state.lock().await;
            st.backend_connected = true;
            let prev_focused = st
                .windows
                .values()
                .find(|w| w.focused)
                .map(|w| w.id.clone());
            let prev_ids: std::collections::BTreeSet<String> = st.windows.keys().cloned().collect();
            let mut next_map = BTreeMap::new();
            for mut meta in parsed_windows {
                if let Some(&override_mode) = st.privacy_overrides.get(&meta.id) {
                    meta.privacy_shield = override_mode;
                }
                next_map.insert(meta.id.clone(), meta);
            }
            let next_ids: std::collections::BTreeSet<String> = next_map.keys().cloned().collect();
            let opened: Vec<String> = next_ids.difference(&prev_ids).cloned().collect();
            let closed: Vec<String> = prev_ids.difference(&next_ids).cloned().collect();
            for gone in &closed {
                st.privacy_overrides.remove(gone);
            }
            let next_focused = next_map.values().find(|w| w.focused).map(|w| w.id.clone());
            st.windows = next_map;
            st.win_gen = st.win_gen.saturating_add(1);

            let mut out_map = BTreeMap::new();
            let primary = parsed_outputs.first().map(|o| o.name.clone());
            for mut output in parsed_outputs {
                if let Some(prev) = st.outputs.get(&output.name) {
                    output.brightness_percent = prev.brightness_percent;
                }
                out_map.insert(output.name.clone(), output);
            }
            st.outputs = out_map;
            st.primary_output = primary;
            st.display_gen = st.display_gen.saturating_add(1);

            (
                opened,
                closed,
                (next_focused != prev_focused).then_some(next_focused),
            )
        };

        for id in opened {
            self.win_events
                .emit("window_opened", json!({ "window_id": id }));
        }
        for id in closed {
            self.win_events
                .emit("window_closed", json!({ "window_id": id }));
        }
        if let Some(focused) = new_focus {
            self.win_events
                .emit("focus_changed", json!({ "window_id": focused }));
        }
        Ok(())
    }

    async fn send_niri_action(&self, action: Value) -> Result<(), ErrorCode> {
        let Some(socket_path) = self.niri_socket.as_deref() else {
            self.state.lock().await.backend_connected = false;
            return Err(ErrorCode::Io);
        };
        let payload = serde_json::to_string(&json!({ "Action": action }))
            .map_err(|_| ErrorCode::BadRequest)?;
        let reply = match niri_ipc_request(socket_path, &payload).await {
            Ok(reply) => reply,
            Err(code) => {
                self.state.lock().await.backend_connected = false;
                return Err(code);
            }
        };
        if reply.get("Err").is_some() {
            return Err(ErrorCode::BadRequest);
        }
        Ok(())
    }
}

#[async_trait]
impl SysCompositorBackend for NiriCompositorBackend {
    fn events(&self, domain: SysDomain) -> SysEventLog {
        match domain {
            SysDomain::Win => self.win_events.clone(),
            SysDomain::Security => self.sec_events.clone(),
            SysDomain::Input => self.input_events.clone(),
            SysDomain::Clipboard => self.clip_events.clone(),
            SysDomain::Display => self.display_events.clone(),
            _ => self.sec_events.clone(),
        }
    }

    async fn win_status(&self) -> Result<WinStatus, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        let st = self.state.lock().await;
        let focused_id = st
            .windows
            .values()
            .find(|w| w.focused)
            .map(|w| w.id.clone());
        Ok(WinStatus {
            compositor: "niri".to_string(),
            backend_connected: st.backend_connected,
            focused_id,
            window_count: st.windows.len(),
            privacy_shield_supported: false,
            generation: st.win_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn list_window_ids(&self) -> Result<Vec<String>, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        Ok(self.state.lock().await.windows.keys().cloned().collect())
    }

    async fn window_meta(&self, window_id: &str) -> Result<WindowMeta, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        self.state
            .lock()
            .await
            .windows
            .get(window_id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn window_snapshot_png(&self, window_id: &str) -> Result<Vec<u8>, ErrorCode> {
        let exists = self.state.lock().await.windows.contains_key(window_id);
        if !exists {
            return Err(ErrorCode::NotFound);
        }
        // Per-window compositor-redacted snapshot requires `alan-comp` (Step 4).
        Err(ErrorCode::Unsupported)
    }

    async fn win_ctl(&self, command: WinControlCommand) -> Result<(), ErrorCode> {
        match command {
            WinControlCommand::Refresh => self.refresh_from_niri().await,
            WinControlCommand::Focus { window_id } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "FocusWindow": { "id": raw_id } }))
                    .await?;
                self.win_events
                    .emit("focus_changed", json!({ "window_id": window_id }));
                Ok(())
            }
            WinControlCommand::Close { window_id } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "CloseWindow": { "id": raw_id } }))
                    .await?;
                self.win_events
                    .emit("window_closed", json!({ "window_id": window_id }));
                Ok(())
            }
            WinControlCommand::Maximize { window_id } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "FocusWindow": { "id": raw_id } }))
                    .await?;
                self.send_niri_action(json!({ "MaximizeColumn": {} }))
                    .await?;
                self.win_events
                    .emit("layout_changed", json!({ "window_id": window_id }));
                Ok(())
            }
            WinControlCommand::MoveColumn { window_id, index } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "FocusWindow": { "id": raw_id } }))
                    .await?;
                self.send_niri_action(json!({ "MoveColumnToIndex": { "index": index } }))
                    .await?;
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "column_index": index }),
                );
                Ok(())
            }
            WinControlCommand::Resize { window_id, ratio } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "FocusWindow": { "id": raw_id } }))
                    .await?;
                let pct = f64::from(ratio * 100.0);
                self.send_niri_action(
                    json!({ "SetColumnWidth": { "change": { "SetProportion": pct } } }),
                )
                .await?;
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "ratio": ratio }),
                );
                Ok(())
            }
            WinControlCommand::ScrollTo { window_id } => {
                let raw_id = parse_niri_window_id(&window_id)?;
                self.send_niri_action(json!({ "FocusWindow": { "id": raw_id } }))
                    .await?;
                self.win_events
                    .emit("focus_changed", json!({ "window_id": window_id }));
                Ok(())
            }
            WinControlCommand::SetPrivacy { window_id, mode } => {
                {
                    let mut st = self.state.lock().await;
                    let win = st.windows.get_mut(&window_id).ok_or(ErrorCode::NotFound)?;
                    if win.privacy_shield == PrivacyShieldMode::PasswordInput {
                        return Err(ErrorCode::NoAccess);
                    }
                    win.privacy_shield = mode;
                    st.privacy_overrides.insert(window_id.clone(), mode);
                    st.win_gen = st.win_gen.saturating_add(1);
                }
                self.win_events.emit(
                    "privacy_changed",
                    json!({ "window_id": window_id, "privacy_shield": mode }),
                );
                Ok(())
            }
        }
    }

    async fn security_status(&self) -> Result<SecurityStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(SecurityStatus {
            compositor: "niri".to_string(),
            backend_connected: st.backend_connected,
            secure_input: SecureInputState::Unverifiable,
            secure_input_reason: NIRI_SECURE_INPUT_REASON.to_string(),
            lock_state: st.lock_state,
            privacy_shield_enforced: false,
            native_overlay_supported: false,
            generation: st.sec_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn overlay_state(&self) -> Result<OverlayRuntimeState, ErrorCode> {
        Ok(self.state.lock().await.overlay.clone())
    }

    async fn security_ctl(&self, command: SecurityControlCommand) -> Result<(), ErrorCode> {
        match command {
            SecurityControlCommand::OverlayShow(_) | SecurityControlCommand::OverlayHide => {
                Err(ErrorCode::Unsupported)
            }
            SecurityControlCommand::RevokeAll => {
                {
                    let mut st = self.state.lock().await;
                    st.overlay.visible = false;
                    st.overlay.generation = st.overlay.generation.saturating_add(1);
                    st.sec_gen = st.sec_gen.saturating_add(1);
                }
                self.sec_events
                    .emit("emergency_revoked", json!({ "source": "ctl" }));
                Ok(())
            }
        }
    }

    async fn input_status(&self) -> Result<InputStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(InputStatus {
            compositor: "niri".to_string(),
            backend_connected: st.backend_connected,
            idle_secs: st.idle_secs,
            idle_source: st.idle_source,
            virtual_seat_supported: false,
            active_lease_id: None,
            generation: st.input_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn input_ctl(&self, command: InputControlCommand) -> Result<(), ErrorCode> {
        match command {
            InputControlCommand::CancelAll => {
                self.input_events
                    .emit("cancelled", json!({ "source": "ctl" }));
                Ok(())
            }
            InputControlCommand::SeatAcquire { .. }
            | InputControlCommand::SeatRelease { .. }
            | InputControlCommand::Act(_) => Err(ErrorCode::Unsupported),
        }
    }

    async fn clipboard_status(&self) -> Result<ClipboardStatus, ErrorCode> {
        let st = self.state.lock().await;
        let mime_types = if st.clipboard_text.is_some() && !st.clipboard_sensitive {
            vec!["text/plain;charset=utf-8".to_string()]
        } else {
            Vec::new()
        };
        Ok(ClipboardStatus {
            backend_connected: st.backend_connected,
            change_count: st.clipboard_change_count,
            mime_types,
            source_app: st.clipboard_source_app.clone(),
            sensitive_hint: st.clipboard_sensitive,
            primary_available: st.clipboard_primary.is_some() && !st.clipboard_sensitive,
            generation: st.clip_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn clipboard_text(&self) -> Result<Option<String>, ErrorCode> {
        Ok(self.state.lock().await.clipboard_text.clone())
    }

    async fn clipboard_primary(&self) -> Result<Option<String>, ErrorCode> {
        Ok(self.state.lock().await.clipboard_primary.clone())
    }

    async fn clipboard_ctl(&self, command: ClipboardControlCommand) -> Result<(), ErrorCode> {
        match command {
            ClipboardControlCommand::Clear => {
                let change_count = {
                    let mut st = self.state.lock().await;
                    st.clipboard_change_count = st.clipboard_change_count.saturating_add(1);
                    st.clip_gen = st.clip_gen.saturating_add(1);
                    st.clipboard_sensitive = false;
                    st.clipboard_text = None;
                    st.clipboard_primary = None;
                    st.clipboard_source_app = None;
                    st.clipboard_change_count
                };
                self.clip_events.emit(
                    "clipboard_changed",
                    json!({
                        "change_count": change_count,
                        "sensitive_hint": false,
                    }),
                );
                Ok(())
            }
            // Writing to the live Wayland clipboard requires a seat connection or `alan-comp`.
            ClipboardControlCommand::SetText(_) => Err(ErrorCode::Unsupported),
        }
    }

    async fn display_status(&self) -> Result<DisplayStatus, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        let st = self.state.lock().await;
        Ok(DisplayStatus {
            compositor: "niri".to_string(),
            backend_connected: st.backend_connected,
            outputs: st.outputs.values().cloned().collect(),
            primary_output: st.primary_output.clone(),
            hdr_supported: false,
            generation: st.display_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn list_output_names(&self) -> Result<Vec<String>, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        Ok(self.state.lock().await.outputs.keys().cloned().collect())
    }

    async fn display_output(&self, name: &str) -> Result<DisplayOutputMeta, ErrorCode> {
        if self.niri_socket.is_some() {
            let _ = self.refresh_from_niri().await;
        }
        self.state
            .lock()
            .await
            .outputs
            .get(name)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn display_ctl(&self, command: DisplayControlCommand) -> Result<(), ErrorCode> {
        match command {
            DisplayControlCommand::Dpms { output, on } => {
                let action = if on {
                    json!({ "PowerOnMonitors": {} })
                } else {
                    json!({ "PowerOffMonitors": {} })
                };
                self.send_niri_action(action).await?;
                {
                    let mut st = self.state.lock().await;
                    for (name, meta) in &mut st.outputs {
                        if output == "all" || name == &output {
                            meta.dpms_on = on;
                        }
                    }
                    st.display_gen = st.display_gen.saturating_add(1);
                }
                self.display_events
                    .emit("dpms_changed", json!({ "output": output, "dpms_on": on }));
                Ok(())
            }
            DisplayControlCommand::SetScale { output, scale } => {
                if !self.state.lock().await.outputs.contains_key(&output) {
                    return Err(ErrorCode::NotFound);
                }
                self.send_niri_action(json!({
                    "OutputScale": { "output": output, "scale": scale }
                }))
                .await?;
                self.display_events.emit(
                    "output_changed",
                    json!({ "output": output, "scale": scale }),
                );
                Ok(())
            }
            DisplayControlCommand::SetMode { output, mode } => {
                if !self.state.lock().await.outputs.contains_key(&output) {
                    return Err(ErrorCode::NotFound);
                }
                self.send_niri_action(json!({
                    "OutputMode": { "output": output, "mode": mode }
                }))
                .await?;
                self.display_events
                    .emit("output_changed", json!({ "output": output, "mode": mode }));
                Ok(())
            }
            // Hardware backlight control is served by `alan-sys-hostd` / `alan-comp`, not `niri` IPC.
            DisplayControlCommand::SetBrightness { .. } => Err(ErrorCode::Unsupported),
        }
    }
}

fn parse_niri_window_id(id: &str) -> Result<u64, ErrorCode> {
    let raw = id.strip_prefix("w-").unwrap_or(id);
    raw.parse::<u64>().map_err(|_| ErrorCode::BadRequest)
}

#[cfg(unix)]
async fn niri_ipc_request(socket_path: &Path, request_json: &str) -> Result<Value, ErrorCode> {
    let fut = async {
        let mut stream = UnixStream::connect(socket_path)
            .await
            .map_err(|_| ErrorCode::Io)?;
        let mut line = String::with_capacity(request_json.len() + 1);
        line.push_str(request_json);
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .await
            .map_err(|_| ErrorCode::Io)?;
        stream.shutdown().await.map_err(|_| ErrorCode::Io)?;

        let mut reader = BufReader::new(stream.take((NIRI_MAX_RESPONSE_BYTES + 1) as u64));
        let mut response = Vec::new();
        reader
            .read_until(b'\n', &mut response)
            .await
            .map_err(|_| ErrorCode::Io)?;
        if response.len() > NIRI_MAX_RESPONSE_BYTES {
            return Err(ErrorCode::Io);
        }
        serde_json::from_slice::<Value>(&response).map_err(|_| ErrorCode::Io)
    };
    tokio::time::timeout(NIRI_IPC_TIMEOUT, fut)
        .await
        .map_err(|_| ErrorCode::Io)?
}

#[cfg(not(unix))]
async fn niri_ipc_request(_socket_path: &Path, _request_json: &str) -> Result<Value, ErrorCode> {
    Err(ErrorCode::Unsupported)
}

/// Parse a `niri` IPC `"Windows"` reply (`{"Ok":{"Windows":[...]}}`) into canonical [`WindowMeta`].
pub fn parse_niri_windows_reply(reply: &Value) -> Result<Vec<WindowMeta>, ErrorCode> {
    let arr = reply
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(Value::as_array)
        .ok_or(ErrorCode::Io)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(raw_id) = item.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let app_id = item
            .get("app_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let pid = item
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let focused = item
            .get("is_focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let column_index = item
            .get("layout")
            .and_then(|l| l.get("pos_in_scrolling_layout"))
            .and_then(Value::as_array)
            .and_then(|pos| pos.first())
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let window_size = item
            .get("layout")
            .and_then(|l| l.get("window_size"))
            .and_then(Value::as_array);
        let width = window_size
            .and_then(|s| s.first())
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let height = window_size
            .and_then(|s| s.get(1))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        out.push(WindowMeta {
            id: format!("w-{raw_id}"),
            app_id,
            title,
            pid,
            cgroup: None,
            alan_process: None,
            output: item
                .get("output")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            column_index,
            rect: WindowRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            focused,
            privacy_shield: PrivacyShieldMode::Normal,
        });
    }
    Ok(out)
}

/// Parse a `niri` IPC `"Outputs"` reply (`{"Ok":{"Outputs":{...}}}`) into [`DisplayOutputMeta`].
pub fn parse_niri_outputs_reply(reply: &Value) -> Result<Vec<DisplayOutputMeta>, ErrorCode> {
    let map = reply
        .get("Ok")
        .and_then(|ok| ok.get("Outputs"))
        .and_then(Value::as_object)
        .ok_or(ErrorCode::Io)?;
    let mut out = Vec::with_capacity(map.len());
    for (name, val) in map {
        let logical = val.get("logical");
        let modes = val.get("modes").and_then(Value::as_array);
        let current_idx = val
            .get("current_mode")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        let current_mode = current_idx.and_then(|idx| modes.and_then(|m| m.get(idx)));
        let width = current_mode
            .and_then(|m| m.get("width"))
            .and_then(Value::as_u64)
            .or_else(|| logical.and_then(|l| l.get("width")).and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let height = current_mode
            .and_then(|m| m.get("height"))
            .and_then(Value::as_u64)
            .or_else(|| {
                logical
                    .and_then(|l| l.get("height"))
                    .and_then(Value::as_u64)
            })
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let refresh_mhz = current_mode
            .and_then(|m| m.get("refresh_rate"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(60_000);
        let logical_x = logical
            .and_then(|l| l.get("x"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let logical_y = logical
            .and_then(|l| l.get("y"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let scale = logical
            .and_then(|l| l.get("scale"))
            .and_then(Value::as_f64)
            .map_or(1.0, |v| v as f32);
        out.push(DisplayOutputMeta {
            name: name.clone(),
            width,
            height,
            refresh_mhz,
            logical_x,
            logical_y,
            scale,
            dpms_on: logical.is_some(),
            brightness_percent: None,
        });
    }
    Ok(out)
}

/// Live Unix-socket `aP` service exporting all 5 compositor domains (`sys-win.sock`,
/// `sys-security.sock`, `sys-input.sock`, `sys-clipboard.sock`, `sys-display.sock`).
#[cfg(unix)]
pub struct AlanSysCompositorService {
    socket_dir: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    accept_tasks: Vec<JoinHandle<()>>,
}

#[cfg(unix)]
impl AlanSysCompositorService {
    /// Bind all 5 compositor-domain `aP` Unix sockets (`0600`) inside `socket_dir`.
    pub fn bind<B: SysCompositorBackend + 'static>(
        socket_dir: PathBuf,
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Result<Self> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};

        if let Ok(meta) = std::fs::symlink_metadata(&socket_dir) {
            anyhow::ensure!(
                meta.file_type().is_dir(),
                "refusing to bind sysfs sockets in non-directory {}",
                socket_dir.display()
            );
        } else {
            std::fs::create_dir_all(&socket_dir)
                .with_context(|| format!("create sysfs socket dir {}", socket_dir.display()))?;
        }
        std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", socket_dir.display()))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut accept_tasks = Vec::with_capacity(SysDomain::COMPOSITOR_DOMAINS.len());

        for domain in SysDomain::COMPOSITOR_DOMAINS {
            let sock_path = socket_dir.join(domain.socket_filename());
            if let Ok(meta) = std::fs::symlink_metadata(&sock_path) {
                anyhow::ensure!(
                    meta.file_type().is_socket(),
                    "refusing to replace non-socket path {}",
                    sock_path.display()
                );
                std::fs::remove_file(&sock_path)?;
            }
            let listener = UnixListener::bind(&sock_path)
                .with_context(|| format!("bind {}", sock_path.display()))?;
            std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", sock_path.display()))?;
            let mut rx = shutdown_rx.clone();
            let domain_backend = Arc::clone(&backend);
            let task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rx.changed() => {
                            if *rx.borrow() {
                                break;
                            }
                        }
                        accepted = listener.accept() => {
                            let (stream, _) = match accepted {
                                Ok(conn) => conn,
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                    continue;
                                }
                            };
                            // Allocate a dedicated `SysDomainFs` per Unix client so concurrent
                            // sessions never collide on `aP` fid namespaces while sharing one backend.
                            let Some(srv) = CompositorDomainServers::server_for_domain(
                                domain,
                                Arc::clone(&domain_backend),
                                policy,
                            ) else {
                                continue;
                            };
                            tokio::spawn(async move {
                                let (read_half, write_half) = stream.into_split();
                                let _ = export_file_server(srv, BufReader::new(read_half), write_half).await;
                            });
                        }
                    }
                }
            });
            accept_tasks.push(task);
        }

        Ok(Self {
            socket_dir,
            shutdown_tx,
            accept_tasks,
        })
    }

    pub fn socket_path(&self, domain: SysDomain) -> PathBuf {
        self.socket_dir.join(domain.socket_filename())
    }

    /// Gracefully stop all socket acceptors and remove the exported socket files.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.accept_tasks.drain(..) {
            let _ = task.await;
        }
        self.cleanup_sockets();
    }

    fn cleanup_sockets(&self) {
        use std::os::unix::fs::FileTypeExt;
        for domain in SysDomain::COMPOSITOR_DOMAINS {
            let path = self.socket_path(domain);
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_socket()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[cfg(unix)]
impl Drop for AlanSysCompositorService {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in &self.accept_tasks {
            task.abort();
        }
        self.cleanup_sockets();
    }
}
