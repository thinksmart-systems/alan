//! `niri` IPC adapter (`NiriCompositorBackend`) and multi-socket `aP` exporter
//! (`AlanSysCompositorService`) backing `/srv/sys-{win,security,input,clipboard,display}`.
//!
//! Speaks `niri`'s line-delimited JSON Unix-socket IPC (`$NIRI_SOCKET`) with strict wall-clock
//! timeouts and fail-closed capability reporting: under generic Wayland `niri`, `secure_input`
//! is always [`SecureInputState::Unverifiable`], `native_overlay_supported = false`, and
//! `virtual_seat_supported = false`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, export_file_server};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
#[cfg(unix)]
use tokio::io::BufReader;
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use super::compositor::{
    ClipboardControlCommand, CompositorDomainServers, DisplayControlCommand, InputControlCommand,
    SecurityControlCommand, SysCompositorBackend, WinControlCommand,
};
use super::niri_ipc::{
    niri_ipc_request, parse_niri_mode_to_set, parse_niri_window_id,
    parse_niri_windows_with_workspaces, parse_niri_workspaces_reply, run_niri_event_stream,
};
pub use super::niri_ipc::{parse_niri_outputs_reply, parse_niri_windows_reply};
use super::{
    ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecureInputState, SecurityStatus, SysDomain, SysEventLog, SysIdleSource,
    SysMountPolicy, WinStatus, WindowMeta,
};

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
    /// Serializes end-to-end `$NIRI_SOCKET` snapshot fetches and state commits so concurrent
    /// reads and background observer refreshes can never overwrite newer state with a stale reply.
    refresh_lock: Mutex<()>,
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
            refresh_lock: Mutex::new(()),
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

    /// Perform one bounded, serialized IPC refresh of windows and outputs from `$NIRI_SOCKET`.
    pub async fn refresh_from_niri(&self) -> Result<(), ErrorCode> {
        let _refresh_guard = self.refresh_lock.lock().await;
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
        let ws_reply = match niri_ipc_request(socket_path, "\"Workspaces\"").await {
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

        let workspace_outputs = parse_niri_workspaces_reply(&ws_reply)?;
        let parsed_windows = parse_niri_windows_with_workspaces(&win_reply, &workspace_outputs)?;
        let parsed_outputs = parse_niri_outputs_reply(&out_reply)?;

        let (opened, closed, new_focus, win_deltas, display_deltas) = {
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
            let mut win_deltas: Vec<(&'static str, Value)> = Vec::new();
            for (id, next) in &next_map {
                let Some(prev) = st.windows.get(id) else {
                    continue;
                };
                if prev.output != next.output
                    || prev.column_index != next.column_index
                    || prev.rect != next.rect
                {
                    win_deltas.push((
                        "layout_changed",
                        json!({
                            "window_id": id,
                            "output": next.output,
                            "column_index": next.column_index,
                            "rect": next.rect,
                        }),
                    ));
                }
                if prev.privacy_shield != next.privacy_shield {
                    win_deltas.push((
                        "privacy_changed",
                        json!({
                            "window_id": id,
                            "privacy_shield": next.privacy_shield,
                        }),
                    ));
                }
                if prev.title != next.title
                    || prev.app_id != next.app_id
                    || prev.pid != next.pid
                    || prev.cgroup != next.cgroup
                    || prev.alan_process != next.alan_process
                {
                    // Metadata-only event: never include raw window titles in `/mnt/sys/win/events`.
                    win_deltas.push((
                        "window_changed",
                        json!({ "window_id": id, "app_id": next.app_id }),
                    ));
                }
            }
            let next_focused = next_map.values().find(|w| w.focused).map(|w| w.id.clone());
            if st.windows != next_map {
                st.win_gen = st.win_gen.saturating_add(1);
            }
            st.windows = next_map;

            let mut out_map = BTreeMap::new();
            let primary = parsed_outputs.first().map(|o| o.name.clone());
            for mut output in parsed_outputs {
                if let Some(prev) = st.outputs.get(&output.name) {
                    output.brightness_percent = prev.brightness_percent;
                    // `niri` IPC `Outputs` does not report monitor DPMS state; preserve any
                    // previously observed state rather than inferring it from `logical`.
                    output.dpms_on = prev.dpms_on;
                }
                out_map.insert(output.name.clone(), output);
            }
            let mut display_deltas: Vec<(&'static str, Value)> = Vec::new();
            for (name, next) in &out_map {
                match st.outputs.get(name) {
                    None => {
                        display_deltas.push(("output_added", json!({ "output": name })));
                    }
                    Some(prev) if prev != next => {
                        if prev.dpms_on != next.dpms_on {
                            display_deltas.push((
                                "dpms_changed",
                                json!({ "output": name, "dpms_on": next.dpms_on }),
                            ));
                        }
                        let geometry_or_mode_changed = prev.width != next.width
                            || prev.height != next.height
                            || prev.refresh_mhz != next.refresh_mhz
                            || prev.logical_x != next.logical_x
                            || prev.logical_y != next.logical_y
                            || prev.enabled != next.enabled
                            || (prev.scale - next.scale).abs() > f32::EPSILON;
                        if geometry_or_mode_changed {
                            display_deltas.push((
                                "output_changed",
                                json!({
                                    "output": name,
                                    "width": next.width,
                                    "height": next.height,
                                    "refresh_mhz": next.refresh_mhz,
                                    "scale": next.scale,
                                    "enabled": next.enabled,
                                }),
                            ));
                        }
                    }
                    Some(_) => {}
                }
            }
            for name in st.outputs.keys() {
                if !out_map.contains_key(name) {
                    display_deltas.push(("output_removed", json!({ "output": name })));
                }
            }
            if !display_deltas.is_empty() || st.primary_output != primary {
                st.display_gen = st.display_gen.saturating_add(1);
            }
            st.outputs = out_map;
            st.primary_output = primary;

            (
                opened,
                closed,
                (next_focused != prev_focused).then_some(next_focused),
                win_deltas,
                display_deltas,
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
        for (event, data) in win_deltas {
            self.win_events.emit(event, data);
        }
        for (event, data) in display_deltas {
            self.display_events.emit(event, data);
        }
        Ok(())
    }

    /// Spawn a lifecycle-managed background observer that keeps `/mnt/sys/{win,display}/events`
    /// synchronized with external `niri` changes independently of client snapshot reads.
    ///
    /// Subscribes to `niri`'s `"EventStream"` IPC when available and falls back to bounded
    /// periodic refreshes (`poll_interval`) if the compositor disconnects or rejects streaming.
    pub fn spawn_event_observer(
        self: &Arc<Self>,
        mut shutdown_rx: watch::Receiver<bool>,
        poll_interval: Duration,
    ) -> JoinHandle<()> {
        let backend = Arc::clone(self);
        tokio::spawn(async move {
            let interval = poll_interval.max(Duration::from_millis(50));
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                let Some(sock) = backend.niri_socket.clone() else {
                    if shutdown_rx.changed().await.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                };
                if !run_niri_event_stream(&backend, &sock, &mut shutdown_rx, interval).await {
                    let _ = backend.refresh_from_niri().await;
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(interval) => {}
                    }
                }
            }
        })
    }

    async fn send_niri_action(&self, action: Value) -> Result<(), ErrorCode> {
        let reply = self.send_niri_request(json!({ "Action": action })).await?;
        if reply.get("Err").is_some() {
            return Err(ErrorCode::BadRequest);
        }
        Ok(())
    }

    async fn send_niri_output_action(&self, output: &str, action: Value) -> Result<(), ErrorCode> {
        let reply = self
            .send_niri_request(json!({
                "Output": {
                    "output": output,
                    "action": action,
                }
            }))
            .await?;
        if reply.get("Err").is_some() {
            return Err(ErrorCode::BadRequest);
        }
        match reply
            .get("Ok")
            .and_then(|ok| ok.get("OutputConfigChanged"))
            .and_then(Value::as_str)
        {
            Some("Applied") => Ok(()),
            Some("OutputWasMissing") => Err(ErrorCode::NotFound),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn send_niri_request(&self, request: Value) -> Result<Value, ErrorCode> {
        let Some(socket_path) = self.niri_socket.as_deref() else {
            self.state.lock().await.backend_connected = false;
            return Err(ErrorCode::Io);
        };
        let payload = serde_json::to_string(&request).map_err(|_| ErrorCode::BadRequest)?;
        match niri_ipc_request(socket_path, &payload).await {
            Ok(reply) => Ok(reply),
            Err(code) => {
                self.state.lock().await.backend_connected = false;
                Err(code)
            }
        }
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
            // Mutating or clearing the live Wayland clipboard requires a Wayland data-control
            // seat adapter or `alan-comp`; do not claim success for in-memory-only changes.
            ClipboardControlCommand::Clear | ClipboardControlCommand::SetText(_) => {
                Err(ErrorCode::Unsupported)
            }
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
                // `niri`'s `PowerOnMonitors`/`PowerOffMonitors` IPC action is session-global;
                // reject per-output DPMS rather than toggling every monitor.
                if output != "all" {
                    return Err(ErrorCode::Unsupported);
                }
                let action = if on {
                    json!({ "PowerOnMonitors": {} })
                } else {
                    json!({ "PowerOffMonitors": {} })
                };
                self.send_niri_action(action).await?;
                {
                    let mut st = self.state.lock().await;
                    for meta in st.outputs.values_mut() {
                        meta.dpms_on = Some(on);
                    }
                    st.display_gen = st.display_gen.saturating_add(1);
                }
                self.display_events
                    .emit("dpms_changed", json!({ "output": "all", "dpms_on": on }));
                Ok(())
            }
            DisplayControlCommand::SetScale { output, scale } => {
                self.send_niri_output_action(
                    &output,
                    json!({ "Scale": { "scale": { "Specific": f64::from(scale) } } }),
                )
                .await?;
                self.display_events.emit(
                    "output_changed",
                    json!({ "output": output, "scale": scale }),
                );
                Ok(())
            }
            DisplayControlCommand::SetMode { output, mode } => {
                let mode_to_set = parse_niri_mode_to_set(&mode)?;
                self.send_niri_output_action(&output, json!({ "Mode": { "mode": mode_to_set } }))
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
