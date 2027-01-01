//! In-process [`SysCompositorBackend`] state for `alan-comp`.
//!
//! Projects all five compositor `/mnt/sys/{win,security,input,clipboard,display}` domains directly
//! from [`LayoutEngine`] and compositor-owned runtime state, emitting metadata-only NDJSON events
//! and typed [`CompositorCommand`] notifications for downstream Wayland/DRM backends.

use std::time::Instant;

use alan_ap::ErrorCode;
use alan_sysfs::{
    ClipboardControlCommand, ClipboardStatus, DisplayControlCommand, DisplayOutputMeta,
    DisplayStatus, InputControlCommand, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecureInputState, SecurityControlCommand, SecurityStatus,
    SysCompositorBackend, SysDomain, SysEventLog, SysIdleSource, WinControlCommand, WinStatus,
    WindowMeta,
};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use tokio::sync::{Mutex, mpsc};

pub use crate::command::{CompositorCommand, CompositorCommandReceiver};
use crate::command::{CompositorCommandSender, ParsedDisplayMode, parse_display_mode};
use crate::config::{AlanCompConfig, KeyAction};
use crate::layout::{LayoutEngine, OutputConfig, WindowInput};

/// Default virtual output registered by `--backend headless`.
pub const DEFAULT_HEADLESS_OUTPUT: &str = "HEADLESS-1";

/// Default headless virtual output width in pixels.
pub const DEFAULT_HEADLESS_WIDTH: u32 = 1920;

/// Default headless virtual output height in pixels.
pub const DEFAULT_HEADLESS_HEIGHT: u32 = 1080;

/// Default headless virtual output refresh rate in millihertz (60 Hz).
pub const DEFAULT_HEADLESS_REFRESH_MHZ: u32 = 60_000;

/// Honest Step 3 fail-closed secure-input reason before Step 4 compositor Privacy Shield lands.
pub const ALAN_COMP_MVP_SECURE_INPUT_REASON: &str = "alan_comp_mvp_privacy_shield_pending_step4";

struct CompState {
    config: AlanCompConfig,
    layout: LayoutEngine,
    win_gen: u64,
    sec_gen: u64,
    input_gen: u64,
    clip_gen: u64,
    display_gen: u64,
    lock_state: LockState,
    overlay: OverlayRuntimeState,
    active_lease_id: Option<String>,
    idle_secs: Option<f64>,
    idle_source: SysIdleSource,
    last_physical_input_at: Option<Instant>,
    clipboard_change_count: u64,
    clipboard_text: Option<String>,
    clipboard_primary: Option<String>,
    clipboard_sensitive: bool,
    clipboard_source_app: Option<String>,
}

impl CompState {
    fn new(config: AlanCompConfig) -> Self {
        let layout = LayoutEngine::new(config.layout.clone());
        Self {
            config,
            layout,
            win_gen: 1,
            sec_gen: 1,
            input_gen: 1,
            clip_gen: 1,
            display_gen: 1,
            lock_state: LockState::Unlocked,
            overlay: OverlayRuntimeState {
                visible: false,
                click_through: true,
                ..OverlayRuntimeState::default()
            },
            active_lease_id: None,
            idle_secs: None,
            idle_source: SysIdleSource::Unavailable,
            last_physical_input_at: None,
            clipboard_change_count: 0,
            clipboard_text: None,
            clipboard_primary: None,
            clipboard_sensitive: false,
            clipboard_source_app: None,
        }
    }

    fn effective_idle(&self) -> (Option<f64>, SysIdleSource) {
        if let Some(instant) = self.last_physical_input_at
            && self.idle_source == SysIdleSource::LibinputPhysical
        {
            return (
                Some(instant.elapsed().as_secs_f64()),
                SysIdleSource::LibinputPhysical,
            );
        }
        (self.idle_secs, self.idle_source)
    }
}

/// Native `alan-comp` compositor backend implementing [`SysCompositorBackend`] in-process.
pub struct AlanCompBackend {
    state: Mutex<CompState>,
    win_events: SysEventLog,
    sec_events: SysEventLog,
    input_events: SysEventLog,
    clip_events: SysEventLog,
    display_events: SysEventLog,
    commands: Option<CompositorCommandSender>,
}

impl AlanCompBackend {
    /// Create a backend with no command receiver (suitable for headless `/mnt/sys/*` mode).
    pub fn new(config: AlanCompConfig) -> Self {
        Self::build(config, None)
    }

    /// Create a backend coupled to a bounded [`CompositorCommand`] channel with a dedicated
    /// non-droppable emergency revocation lane for Wayland/DRM loops.
    pub fn with_command_channel(
        config: AlanCompConfig,
        capacity: usize,
    ) -> (Self, CompositorCommandReceiver) {
        let (tx, rx) = CompositorCommandSender::channel(capacity);
        (Self::build(config, Some(tx)), rx)
    }

    fn build(config: AlanCompConfig, commands: Option<CompositorCommandSender>) -> Self {
        Self {
            state: Mutex::new(CompState::new(config)),
            win_events: SysEventLog::new(SysDomain::Win),
            sec_events: SysEventLog::new(SysDomain::Security),
            input_events: SysEventLog::new(SysDomain::Input),
            clip_events: SysEventLog::new(SysDomain::Clipboard),
            display_events: SysEventLog::new(SysDomain::Display),
            commands,
        }
    }

    fn reserve_command(&self) -> Result<Option<mpsc::Permit<'_, CompositorCommand>>, ErrorCode> {
        match &self.commands {
            Some(sender) => sender.try_reserve().map(Some),
            None => Ok(None),
        }
    }

    fn commit_command(
        permit: Option<mpsc::Permit<'_, CompositorCommand>>,
        command: CompositorCommand,
    ) {
        if let Some(permit) = permit {
            permit.send(command);
        }
    }

    /// Register the default `HEADLESS-1` (`1920x1080@60Hz`, scale `1.0`) virtual output.
    pub async fn register_default_headless_output(&self) -> Result<(), ErrorCode> {
        self.register_output(OutputConfig {
            name: DEFAULT_HEADLESS_OUTPUT.to_string(),
            width: DEFAULT_HEADLESS_WIDTH,
            height: DEFAULT_HEADLESS_HEIGHT,
            refresh_mhz: DEFAULT_HEADLESS_REFRESH_MHZ,
            logical_x: 0,
            logical_y: 0,
            scale: 1.0,
            enabled: true,
            dpms_on: Some(true),
            brightness_percent: Some(100),
        })
        .await
    }

    /// Register or update a logical output and emit `output_added` / `output_changed`
    /// (plus `layout_changed` for any reattached or geometry-recomputed windows).
    pub async fn register_output(&self, output: OutputConfig) -> Result<(), ErrorCode> {
        let name = output.name.clone();
        let next_geom = output.geometry_key();
        let meta = output.to_display_meta();
        let (added, layout_affected) = {
            let mut st = self.state.lock().await;
            let prev_geom = st
                .layout
                .output_strip(&name)
                .map(|strip| strip.output.geometry_key());
            let detached_before = st.layout.detached_window_ids();
            let added = st.layout.register_output(output)?;
            st.display_gen = st.display_gen.saturating_add(1);
            let layout_affected = if added {
                detached_before
            } else if prev_geom != Some(next_geom) {
                st.layout.output_window_ids(&name)
            } else {
                Vec::new()
            };
            if !layout_affected.is_empty() {
                st.win_gen = st.win_gen.saturating_add(1);
            }
            (added, layout_affected)
        };
        if added {
            self.display_events
                .emit("output_added", json!({ "output": name }));
        } else {
            self.display_events.emit(
                "output_changed",
                json!({
                    "output": name,
                    "width": meta.width,
                    "height": meta.height,
                    "refresh_mhz": meta.refresh_mhz,
                    "scale": meta.scale,
                    "enabled": meta.enabled,
                }),
            );
        }
        for id in layout_affected {
            self.win_events
                .emit("layout_changed", json!({ "window_id": id }));
        }
        Ok(())
    }

    /// Remove an output, migrating any windows onto the remaining primary output.
    pub async fn remove_output(&self, name: &str) -> Result<(), ErrorCode> {
        let migrated = {
            let mut st = self.state.lock().await;
            let migrated = st.layout.remove_output(name)?;
            st.display_gen = st.display_gen.saturating_add(1);
            if !migrated.is_empty() {
                st.win_gen = st.win_gen.saturating_add(1);
            }
            migrated
        };
        self.display_events
            .emit("output_removed", json!({ "output": name }));
        for id in migrated {
            self.win_events
                .emit("layout_changed", json!({ "window_id": id }));
        }
        Ok(())
    }

    /// Map a window into the layout engine and emit metadata-only `window_opened` / `focus_changed`.
    pub async fn add_window(&self, input: WindowInput) -> Result<WindowMeta, ErrorCode> {
        let meta = {
            let mut st = self.state.lock().await;
            let meta = st.layout.add_window(input)?;
            st.win_gen = st.win_gen.saturating_add(1);
            meta
        };
        // Metadata-only event: never emit raw window titles in `/mnt/sys/win/events`.
        self.win_events.emit(
            "window_opened",
            json!({
                "window_id": meta.id,
                "app_id": meta.app_id,
                "output": meta.output,
                "column_index": meta.column_index,
            }),
        );
        self.win_events
            .emit("focus_changed", json!({ "window_id": meta.id }));
        Ok(meta)
    }

    /// Unmap a window from the layout engine and emit `window_closed` (and `focus_changed`).
    pub async fn remove_window(&self, window_id: &str) -> Result<(), ErrorCode> {
        let (prev_focus, next_focus) = {
            let mut st = self.state.lock().await;
            let prev = st.layout.focused_window().map(str::to_string);
            let next = st.layout.remove_window(window_id)?;
            st.win_gen = st.win_gen.saturating_add(1);
            (prev, next)
        };
        self.win_events
            .emit("window_closed", json!({ "window_id": window_id }));
        if prev_focus != next_focus {
            self.win_events
                .emit("focus_changed", json!({ "window_id": next_focus }));
        }
        Ok(())
    }

    /// Update compositor-attested password-input Privacy Shield posture on a window.
    pub async fn set_window_password_input(
        &self,
        window_id: &str,
        active: bool,
    ) -> Result<PrivacyShieldMode, ErrorCode> {
        let mode = {
            let mut st = self.state.lock().await;
            let mode = st.layout.set_compositor_password_input(window_id, active)?;
            st.win_gen = st.win_gen.saturating_add(1);
            mode
        };
        self.win_events.emit(
            "privacy_changed",
            json!({ "window_id": window_id, "privacy_shield": mode }),
        );
        Ok(mode)
    }

    /// Update external session lock/sleep state and emit `lock_changed`.
    pub async fn set_lock_state(&self, lock_state: LockState) {
        let changed = {
            let mut st = self.state.lock().await;
            if st.lock_state != lock_state {
                st.lock_state = lock_state;
                st.sec_gen = st.sec_gen.saturating_add(1);
                true
            } else {
                false
            }
        };
        if changed {
            self.sec_events
                .emit("lock_changed", json!({ "lock_state": lock_state.as_str() }));
        }
    }

    /// Record physical HID input activity, resetting `/mnt/sys/input/idle_secs` to `0.0`.
    pub async fn record_physical_input(&self) {
        let mut st = self.state.lock().await;
        st.last_physical_input_at = Some(Instant::now());
        st.idle_secs = Some(0.0);
        st.idle_source = SysIdleSource::LibinputPhysical;
        st.input_gen = st.input_gen.saturating_add(1);
    }

    /// Record an explicit idle duration sample and its provenance.
    pub async fn set_idle_sample(&self, idle_secs: Option<f64>, idle_source: SysIdleSource) {
        let mut st = self.state.lock().await;
        st.last_physical_input_at = None;
        st.idle_secs = idle_secs;
        st.idle_source = idle_source;
        st.input_gen = st.input_gen.saturating_add(1);
    }

    /// Update clipboard observation from the Wayland data-device seat, scrubbing plaintext
    /// whenever `sensitive_hint` is set and emitting metadata-only `clipboard_changed` events.
    pub async fn update_clipboard(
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
        // Metadata-only event: NEVER carry clipboard plaintext.
        self.clip_events.emit(
            "clipboard_changed",
            json!({
                "change_count": change_count,
                "sensitive_hint": sensitive,
            }),
        );
    }

    /// Dispatch a built-in AlanOS compositor keybinding action.
    pub async fn handle_key_action(&self, action: KeyAction) -> Result<(), ErrorCode> {
        match action {
            KeyAction::SpawnTerminal => {
                let st = self.state.lock().await;
                let permit = self.reserve_command()?;
                let argv = st.config.keybindings.spawn_terminal.clone();
                Self::commit_command(permit, CompositorCommand::SpawnTerminal { argv });
                Ok(())
            }
            KeyAction::CloseFocused => {
                let focused = self
                    .state
                    .lock()
                    .await
                    .layout
                    .focused_window()
                    .map(str::to_string);
                if let Some(window_id) = focused {
                    self.win_ctl(WinControlCommand::Close { window_id }).await?;
                }
                Ok(())
            }
            KeyAction::FocusColumnPrev => self.shift_focus_column(-1).await,
            KeyAction::FocusColumnNext => self.shift_focus_column(1).await,
            KeyAction::MaximizeFocused => {
                let focused = self
                    .state
                    .lock()
                    .await
                    .layout
                    .focused_window()
                    .map(str::to_string);
                if let Some(window_id) = focused {
                    self.win_ctl(WinControlCommand::Maximize { window_id })
                        .await?;
                }
                Ok(())
            }
            KeyAction::EmergencyRevokeAll => self.revoke_all("hotkey").await,
        }
    }

    async fn shift_focus_column(&self, delta: i32) -> Result<(), ErrorCode> {
        let changed_id = {
            let mut st = self.state.lock().await;
            let prev = st.layout.focused_window().map(str::to_string);
            let target = st.layout.peek_focus_column_delta(delta);
            if target.is_none() || target == prev {
                None
            } else {
                let permit = self.reserve_command()?;
                let next = st.layout.focus_column_delta(delta)?;
                st.win_gen = st.win_gen.saturating_add(1);
                if let Some(window_id) = next {
                    Self::commit_command(
                        permit,
                        CompositorCommand::FocusWindow {
                            window_id: window_id.clone(),
                        },
                    );
                    Some(window_id)
                } else {
                    None
                }
            }
        };
        if let Some(window_id) = changed_id {
            self.win_events
                .emit("focus_changed", json!({ "window_id": window_id }));
        }
        Ok(())
    }

    async fn revoke_all(&self, source: &str) -> Result<(), ErrorCode> {
        let (had_lease, revoke_res) = {
            let mut st = self.state.lock().await;
            st.overlay.visible = false;
            st.overlay.generation = st.overlay.generation.saturating_add(1);
            st.sec_gen = st.sec_gen.saturating_add(1);
            let had_lease = st.active_lease_id.take().is_some();
            st.input_gen = st.input_gen.saturating_add(1);
            let revoke_res = match &self.commands {
                Some(sender) => sender.send_emergency_revoke(),
                None => Ok(()),
            };
            (had_lease, revoke_res)
        };
        self.sec_events
            .emit("emergency_revoked", json!({ "source": source }));
        if had_lease {
            self.input_events
                .emit("cancelled", json!({ "source": source }));
        }
        revoke_res
    }

    /// Return current scroll offset for `output_name`, if registered.
    pub async fn output_scroll_offset(&self, output_name: &str) -> Option<i32> {
        self.state
            .lock()
            .await
            .layout
            .output_strip(output_name)
            .map(|strip| strip.scroll_offset)
    }
}

#[async_trait]
impl SysCompositorBackend for AlanCompBackend {
    fn events(&self, domain: SysDomain) -> SysEventLog {
        match domain {
            SysDomain::Win => self.win_events.clone(),
            SysDomain::Security => self.sec_events.clone(),
            SysDomain::Input => self.input_events.clone(),
            SysDomain::Clipboard => self.clip_events.clone(),
            SysDomain::Display => self.display_events.clone(),
            SysDomain::Audio | SysDomain::Net | SysDomain::Power => self.sec_events.clone(),
        }
    }

    async fn win_status(&self) -> Result<WinStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(WinStatus {
            compositor: "alan-comp".to_string(),
            backend_connected: true,
            focused_id: st.layout.focused_window().map(str::to_string),
            window_count: st.layout.window_count(),
            privacy_shield_supported: false,
            generation: st.win_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn list_window_ids(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(self.state.lock().await.layout.window_ids())
    }

    async fn window_meta(&self, window_id: &str) -> Result<WindowMeta, ErrorCode> {
        self.state
            .lock()
            .await
            .layout
            .window(window_id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn window_snapshot_png(&self, window_id: &str) -> Result<Vec<u8>, ErrorCode> {
        if self.state.lock().await.layout.window(window_id).is_none() {
            return Err(ErrorCode::NotFound);
        }
        // Frame-composition Privacy Shield PNG rendering lands in Step 4.1.
        Err(ErrorCode::Unsupported)
    }

    async fn win_ctl(&self, command: WinControlCommand) -> Result<(), ErrorCode> {
        match command {
            WinControlCommand::Refresh => Ok(()),
            WinControlCommand::Focus { window_id } => {
                {
                    let mut st = self.state.lock().await;
                    if st.layout.window(&window_id).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    let permit = self.reserve_command()?;
                    st.layout.focus_window(&window_id)?;
                    st.win_gen = st.win_gen.saturating_add(1);
                    Self::commit_command(
                        permit,
                        CompositorCommand::FocusWindow {
                            window_id: window_id.clone(),
                        },
                    );
                }
                self.win_events
                    .emit("focus_changed", json!({ "window_id": window_id }));
                Ok(())
            }
            WinControlCommand::Close { window_id } => {
                let forwarded = {
                    let st = self.state.lock().await;
                    if st.layout.window(&window_id).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    if let Some(permit) = self.reserve_command()? {
                        // Command-backed Wayland/DRM consumers forward a close request to the
                        // client and invoke `remove_window` once the surface actually unmaps.
                        permit.send(CompositorCommand::CloseWindow {
                            window_id: window_id.clone(),
                        });
                        true
                    } else {
                        false
                    }
                };
                if forwarded {
                    Ok(())
                } else {
                    self.remove_window(&window_id).await
                }
            }
            WinControlCommand::Maximize { window_id } => {
                let maximized = {
                    let mut st = self.state.lock().await;
                    let maximized = st.layout.toggle_maximize(&window_id)?;
                    st.win_gen = st.win_gen.saturating_add(1);
                    maximized
                };
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "maximized": maximized }),
                );
                Ok(())
            }
            WinControlCommand::MoveColumn { window_id, index } => {
                let final_index = {
                    let mut st = self.state.lock().await;
                    let final_index = st.layout.move_column(&window_id, index)?;
                    st.win_gen = st.win_gen.saturating_add(1);
                    final_index
                };
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "column_index": final_index }),
                );
                Ok(())
            }
            WinControlCommand::Resize { window_id, ratio } => {
                {
                    let mut st = self.state.lock().await;
                    st.layout.resize_column(&window_id, ratio)?;
                    st.win_gen = st.win_gen.saturating_add(1);
                }
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "ratio": ratio }),
                );
                Ok(())
            }
            WinControlCommand::ScrollTo { window_id } => {
                let scroll_offset = {
                    let mut st = self.state.lock().await;
                    let offset = st.layout.scroll_to(&window_id)?;
                    st.win_gen = st.win_gen.saturating_add(1);
                    offset
                };
                self.win_events.emit(
                    "layout_changed",
                    json!({ "window_id": window_id, "scroll_offset": scroll_offset }),
                );
                Ok(())
            }
            WinControlCommand::SetPrivacy { window_id, mode } => {
                {
                    let mut st = self.state.lock().await;
                    st.layout.set_privacy_shield(&window_id, mode)?;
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
            compositor: "alan-comp".to_string(),
            backend_connected: true,
            secure_input: SecureInputState::Unverifiable,
            secure_input_reason: ALAN_COMP_MVP_SECURE_INPUT_REASON.to_string(),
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
            SecurityControlCommand::RevokeAll => self.revoke_all("ctl").await,
        }
    }

    async fn input_status(&self) -> Result<InputStatus, ErrorCode> {
        let st = self.state.lock().await;
        let (idle_secs, idle_source) = st.effective_idle();
        Ok(InputStatus {
            compositor: "alan-comp".to_string(),
            backend_connected: true,
            idle_secs,
            idle_source,
            virtual_seat_supported: false,
            active_lease_id: st.active_lease_id.clone(),
            generation: st.input_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn input_ctl(&self, command: InputControlCommand) -> Result<(), ErrorCode> {
        match command {
            InputControlCommand::CancelAll => {
                {
                    let mut st = self.state.lock().await;
                    st.active_lease_id = None;
                    st.input_gen = st.input_gen.saturating_add(1);
                }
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
            backend_connected: true,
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
        let st = self.state.lock().await;
        if st.clipboard_sensitive {
            return Err(ErrorCode::SecretRedacted);
        }
        Ok(st.clipboard_text.clone())
    }

    async fn clipboard_primary(&self) -> Result<Option<String>, ErrorCode> {
        let st = self.state.lock().await;
        if st.clipboard_sensitive {
            return Err(ErrorCode::SecretRedacted);
        }
        Ok(st.clipboard_primary.clone())
    }

    async fn clipboard_ctl(&self, command: ClipboardControlCommand) -> Result<(), ErrorCode> {
        match command {
            ClipboardControlCommand::Clear => {
                let change_count = {
                    let mut st = self.state.lock().await;
                    let permit = self.reserve_command()?;
                    st.clipboard_text = None;
                    st.clipboard_primary = None;
                    st.clipboard_sensitive = false;
                    st.clipboard_source_app = None;
                    st.clipboard_change_count = st.clipboard_change_count.saturating_add(1);
                    st.clip_gen = st.clip_gen.saturating_add(1);
                    Self::commit_command(permit, CompositorCommand::ClipboardClear);
                    st.clipboard_change_count
                };
                self.clip_events.emit(
                    "clipboard_changed",
                    json!({
                        "change_count": change_count,
                        "sensitive_hint": false,
                        "cleared": true,
                    }),
                );
                Ok(())
            }
            ClipboardControlCommand::SetText(text) => {
                let byte_len = text.len();
                let change_count = {
                    let mut st = self.state.lock().await;
                    let permit = self.reserve_command()?;
                    st.clipboard_text = Some(text.clone());
                    st.clipboard_sensitive = false;
                    st.clipboard_source_app = Some("alan-comp".to_string());
                    st.clipboard_change_count = st.clipboard_change_count.saturating_add(1);
                    st.clip_gen = st.clip_gen.saturating_add(1);
                    Self::commit_command(permit, CompositorCommand::ClipboardSetText { text });
                    st.clipboard_change_count
                };
                // Metadata-only event: NEVER carry clipboard plaintext.
                self.clip_events.emit(
                    "clipboard_changed",
                    json!({
                        "change_count": change_count,
                        "sensitive_hint": false,
                        "byte_len": byte_len,
                    }),
                );
                Ok(())
            }
        }
    }

    async fn display_status(&self) -> Result<DisplayStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(DisplayStatus {
            compositor: "alan-comp".to_string(),
            backend_connected: true,
            outputs: st.layout.display_outputs(),
            primary_output: st.layout.primary_output().map(str::to_string),
            hdr_supported: false,
            generation: st.display_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn list_output_names(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(self.state.lock().await.layout.output_names())
    }

    async fn display_output(&self, name: &str) -> Result<DisplayOutputMeta, ErrorCode> {
        self.state
            .lock()
            .await
            .layout
            .output_strip(name)
            .map(|strip| strip.output.to_display_meta())
            .ok_or(ErrorCode::NotFound)
    }

    async fn display_ctl(&self, command: DisplayControlCommand) -> Result<(), ErrorCode> {
        match command {
            DisplayControlCommand::Dpms { output, on } => {
                {
                    let mut st = self.state.lock().await;
                    if output != "all" && st.layout.output_strip(&output).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    let permit = self.reserve_command()?;
                    if output == "all" {
                        st.layout.set_all_dpms(on);
                    } else {
                        st.layout.update_output(&output, |strip| {
                            strip.output.dpms_on = Some(on);
                            Ok(())
                        })?;
                    }
                    st.display_gen = st.display_gen.saturating_add(1);
                    Self::commit_command(
                        permit,
                        CompositorCommand::Dpms {
                            output: output.clone(),
                            on,
                        },
                    );
                }
                self.display_events
                    .emit("dpms_changed", json!({ "output": output, "dpms_on": on }));
                Ok(())
            }
            DisplayControlCommand::SetScale { output, scale } => {
                if !scale.is_finite() || !(0.25..=4.0).contains(&scale) {
                    return Err(ErrorCode::BadRequest);
                }
                let layout_affected = {
                    let mut st = self.state.lock().await;
                    if st.layout.output_strip(&output).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    let permit = self.reserve_command()?;
                    let affected = st.layout.update_output(&output, |strip| {
                        strip.output.scale = scale;
                        Ok(())
                    })?;
                    st.display_gen = st.display_gen.saturating_add(1);
                    let layout_affected = if affected > 0 {
                        st.win_gen = st.win_gen.saturating_add(1);
                        st.layout.output_window_ids(&output)
                    } else {
                        Vec::new()
                    };
                    Self::commit_command(
                        permit,
                        CompositorCommand::SetScale {
                            output: output.clone(),
                            scale,
                        },
                    );
                    layout_affected
                };
                self.display_events.emit(
                    "output_changed",
                    json!({ "output": output, "scale": scale }),
                );
                for id in layout_affected {
                    self.win_events
                        .emit("layout_changed", json!({ "window_id": id }));
                }
                Ok(())
            }
            DisplayControlCommand::SetMode { output, mode } => {
                let parsed = parse_display_mode(&mode)?;
                let (width, height, refresh_mhz, layout_affected) = {
                    let mut st = self.state.lock().await;
                    if st.layout.output_strip(&output).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    let permit = self.reserve_command()?;
                    let mut resolved = (0u32, 0u32, 0u32);
                    let affected = st.layout.update_output(&output, |strip| {
                        let (w, h, r) = match parsed {
                            ParsedDisplayMode::Auto => (
                                strip.native_width,
                                strip.native_height,
                                strip.native_refresh_mhz,
                            ),
                            ParsedDisplayMode::Specific {
                                width,
                                height,
                                refresh_mhz,
                            } => (
                                width,
                                height,
                                refresh_mhz.unwrap_or(strip.output.refresh_mhz),
                            ),
                        };
                        strip.output.width = w;
                        strip.output.height = h;
                        strip.output.refresh_mhz = r;
                        resolved = (w, h, r);
                        Ok(())
                    })?;
                    st.display_gen = st.display_gen.saturating_add(1);
                    let layout_affected = if affected > 0 {
                        st.win_gen = st.win_gen.saturating_add(1);
                        st.layout.output_window_ids(&output)
                    } else {
                        Vec::new()
                    };
                    Self::commit_command(
                        permit,
                        CompositorCommand::SetMode {
                            output: output.clone(),
                            width: resolved.0,
                            height: resolved.1,
                            refresh_mhz: resolved.2,
                            mode: mode.clone(),
                        },
                    );
                    (resolved.0, resolved.1, resolved.2, layout_affected)
                };
                self.display_events.emit(
                    "output_changed",
                    json!({
                        "output": output,
                        "width": width,
                        "height": height,
                        "refresh_mhz": refresh_mhz,
                        "mode": mode,
                    }),
                );
                for id in layout_affected {
                    self.win_events
                        .emit("layout_changed", json!({ "window_id": id }));
                }
                Ok(())
            }
            DisplayControlCommand::SetBrightness { output, percent } => {
                if percent > 100 {
                    return Err(ErrorCode::BadRequest);
                }
                {
                    let mut st = self.state.lock().await;
                    if st.layout.output_strip(&output).is_none() {
                        return Err(ErrorCode::NotFound);
                    }
                    let permit = self.reserve_command()?;
                    st.layout.update_output(&output, |strip| {
                        strip.output.brightness_percent = Some(percent);
                        Ok(())
                    })?;
                    st.display_gen = st.display_gen.saturating_add(1);
                    Self::commit_command(
                        permit,
                        CompositorCommand::SetBrightness {
                            output: output.clone(),
                            percent,
                        },
                    );
                }
                self.display_events.emit(
                    "brightness_changed",
                    json!({ "output": output, "brightness_percent": percent }),
                );
                Ok(())
            }
        }
    }
}

#[path = "state_helpers.rs"]
mod helpers;

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
