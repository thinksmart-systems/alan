//! Deterministic continuous horizontal tiling layout engine across logical outputs.
//!
//! Each output owns an independent horizontal [`OutputStrip`] of ordered [`ColumnLayout`]
//! entries and a viewport `scroll_offset`. Every window mutation (`add_window`, `remove_window`,
//! `focus_window`, `focus_column_delta`, `move_column`, `resize_column`, `toggle_maximize`,
//! `scroll_to`) deterministically recomputes logical [`WindowRect`] coordinates respecting
//! `gap_px`, proportional widths, logical output bounds, and viewport auto-scrolling.

use std::collections::BTreeMap;

use alan_ap::ErrorCode;
use alan_sysfs::{
    DisplayOutputMeta, PrivacyShieldMode, WindowMeta, WindowRect, valid_sys_entry_id,
};

use crate::config::LayoutConfig;

/// Output registration and mutable display geometry state.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputConfig {
    /// Canonical output connector name (e.g. `"HEADLESS-1"`, `"eDP-1"`, `"DP-1"`).
    pub name: String,
    /// Physical mode width in pixels.
    pub width: u32,
    /// Physical mode height in pixels.
    pub height: u32,
    /// Refresh rate in millihertz (e.g. `60_000` for 60 Hz).
    pub refresh_mhz: u32,
    /// Logical desktop X origin.
    pub logical_x: i32,
    /// Logical desktop Y origin.
    pub logical_y: i32,
    /// Output scale factor (`0.25..=4.0`).
    pub scale: f32,
    /// Whether the output is mapped to the logical desktop.
    pub enabled: bool,
    /// Authoritative DPMS power state (`Some(true)` = on, `Some(false)` = off).
    pub dpms_on: Option<bool>,
    /// Optional hardware/virtual backlight brightness percentage (`0..=100`).
    pub brightness_percent: Option<u8>,
}

impl OutputConfig {
    /// Project this output into wire-format [`DisplayOutputMeta`].
    pub fn to_display_meta(&self) -> DisplayOutputMeta {
        DisplayOutputMeta {
            name: self.name.clone(),
            width: self.width,
            height: self.height,
            refresh_mhz: self.refresh_mhz,
            logical_x: self.logical_x,
            logical_y: self.logical_y,
            scale: self.scale,
            enabled: self.enabled,
            dpms_on: self.dpms_on,
            brightness_percent: self.brightness_percent,
        }
    }

    /// Logical viewport size `(width, height)` after applying `scale`.
    pub fn logical_size(&self) -> (u32, u32) {
        let scale = if self.scale.is_finite() && self.scale > 0.0 {
            f64::from(self.scale)
        } else {
            1.0
        };
        let width = (f64::from(self.width) / scale).round().max(1.0) as u32;
        let height = (f64::from(self.height) / scale).round().max(1.0) as u32;
        (width, height)
    }

    pub(crate) fn geometry_key(&self) -> (u32, u32, i32, i32, u32) {
        (
            self.width,
            self.height,
            self.logical_x,
            self.logical_y,
            self.scale.to_bits(),
        )
    }
}

/// Metadata required when registering a new window with [`LayoutEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInput {
    /// Stable `/mnt/sys/win/windows/<id>` entry identifier.
    pub id: String,
    /// Wayland `app_id`.
    pub app_id: String,
    /// Window title (projected in `meta.json`, never in `/mnt/sys/win/events`).
    pub title: String,
    /// Owning client PID, when known.
    pub pid: Option<u32>,
    /// Owning client cgroup path, when known.
    pub cgroup: Option<String>,
    /// Associated AlanOS process handle, when known.
    pub alan_process: Option<String>,
    /// Target output name (`None` places on the primary output).
    pub output: Option<String>,
    /// Optional initial proportional column width (`0.1..=1.0`, defaults to config).
    pub width_ratio: Option<f32>,
    /// Initial Privacy Shield posture.
    pub privacy_shield: PrivacyShieldMode,
}

/// One column in an [`OutputStrip`].
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnLayout {
    /// Window hosted by this column.
    pub window_id: String,
    /// Proportional width relative to usable output viewport width (`0.1..=1.0`).
    pub width_ratio: f32,
    /// Whether the column currently fills the entire usable viewport width.
    pub maximized: bool,
    /// Saved width ratio restored when toggling maximize off.
    pub saved_width_ratio: Option<f32>,
}

/// Logical pixel insets reserved by `wlr-layer-shell-v1` exclusive zones on one output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExclusiveInsets {
    /// Reserved logical pixels along the top edge.
    pub top: u32,
    /// Reserved logical pixels along the bottom edge.
    pub bottom: u32,
    /// Reserved logical pixels along the left edge.
    pub left: u32,
    /// Reserved logical pixels along the right edge.
    pub right: u32,
}

/// Horizontal scrolling strip of columns belonging to one logical output.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputStrip {
    /// Current output geometry and display metadata.
    pub output: OutputConfig,
    /// Native physical width recorded on registration (used by `set-mode ... auto`).
    pub native_width: u32,
    /// Native physical height recorded on registration (used by `set-mode ... auto`).
    pub native_height: u32,
    /// Native refresh rate in mHz recorded on registration (used by `set-mode ... auto`).
    pub native_refresh_mhz: u32,
    /// Ordered columns from left (`index 0`) to right.
    pub columns: Vec<ColumnLayout>,
    /// Horizontal viewport scroll offset in logical pixels (`>= 0`).
    pub scroll_offset: i32,
    /// Most recently focused window on this output.
    pub focused_window: Option<String>,
    /// Logical edge insets reserved by mapped `wlr-layer-shell-v1` exclusive zones.
    pub exclusive_insets: ExclusiveInsets,
}

impl OutputStrip {
    fn new(output: OutputConfig) -> Self {
        let native_width = output.width;
        let native_height = output.height;
        let native_refresh_mhz = output.refresh_mhz;
        Self {
            output,
            native_width,
            native_height,
            native_refresh_mhz,
            columns: Vec::new(),
            scroll_offset: 0,
            focused_window: None,
            exclusive_insets: ExclusiveInsets::default(),
        }
    }
}

/// Multi-output continuous horizontal tiling layout engine.
///
/// Column indices projected to [`WindowMeta::column_index`] are 0-based (`0..columns.len()`)
/// matching `move-column <id> <index>` directly.
#[derive(Debug, Clone)]
pub struct LayoutEngine {
    config: LayoutConfig,
    outputs: BTreeMap<String, OutputStrip>,
    primary_output: Option<String>,
    windows: BTreeMap<String, WindowMeta>,
    focused_window: Option<String>,
    /// Columns preserved when the last output disconnects so they reattach on reconnection.
    detached_columns: Vec<ColumnLayout>,
    /// Focused window preserved across a zero-output disconnect/reconnect cycle.
    detached_focused: Option<String>,
    /// Explicit non-password Privacy Shield posture restored after compositor password input ends.
    explicit_privacy: BTreeMap<String, PrivacyShieldMode>,
}

impl LayoutEngine {
    /// Create an empty layout engine driven by `config`.
    pub fn new(config: LayoutConfig) -> Self {
        Self {
            config,
            outputs: BTreeMap::new(),
            primary_output: None,
            windows: BTreeMap::new(),
            focused_window: None,
            detached_columns: Vec::new(),
            detached_focused: None,
            explicit_privacy: BTreeMap::new(),
        }
    }

    /// Return the layout configuration currently in effect.
    pub const fn config(&self) -> &LayoutConfig {
        &self.config
    }

    /// Register a new output or update an existing output's metadata and recompute its layout.
    ///
    /// Returns `Ok(true)` if the output was newly added, or `Ok(false)` if an existing output
    /// was updated.
    pub fn register_output(&mut self, output: OutputConfig) -> Result<bool, ErrorCode> {
        if !valid_sys_entry_id(&output.name)
            || output.width == 0
            || output.height == 0
            || !output.scale.is_finite()
            || !(0.25..=4.0).contains(&output.scale)
        {
            return Err(ErrorCode::BadRequest);
        }
        let name = output.name.clone();
        let (added, needs_recompute) = if let Some(strip) = self.outputs.get_mut(&name) {
            let prev_geom = strip.output.geometry_key();
            strip.output = output;
            (false, strip.output.geometry_key() != prev_geom)
        } else {
            let mut strip = OutputStrip::new(output);
            if !self.detached_columns.is_empty() {
                let reattached = std::mem::take(&mut self.detached_columns);
                for col in reattached {
                    if let Some(meta) = self.windows.get_mut(&col.window_id) {
                        meta.output = Some(name.clone());
                    }
                    strip.columns.push(col);
                }
                let global_reattached = self
                    .focused_window
                    .as_ref()
                    .is_some_and(|id| strip.columns.iter().any(|col| col.window_id == *id));
                let detached_focus = self.detached_focused.take();
                strip.focused_window = if global_reattached {
                    self.focused_window.clone()
                } else {
                    detached_focus
                        .filter(|id| strip.columns.iter().any(|col| col.window_id == *id))
                        .or_else(|| strip.columns.first().map(|col| col.window_id.clone()))
                };
            }
            self.outputs.insert(name.clone(), strip);
            if self.primary_output.is_none() {
                self.primary_output = Some(name.clone());
            }
            (true, true)
        };
        if needs_recompute {
            let focused_col_idx = self.focused_column_index_for_output(&name);
            self.recompute_output(&name, focused_col_idx);
        }
        Ok(added)
    }

    /// Mutate an existing output's configuration and recompute its columns only when output
    /// geometry (`width`, `height`, `logical_x`, `logical_y`, `scale`) actually changed.
    ///
    /// Preserves the caller's explicit viewport scroll offset during non-geometry updates such as
    /// brightness, DPMS, or refresh-rate-only changes.
    pub fn update_output(
        &mut self,
        name: &str,
        mutate: impl FnOnce(&mut OutputStrip) -> Result<(), ErrorCode>,
    ) -> Result<usize, ErrorCode> {
        let strip = self.outputs.get_mut(name).ok_or(ErrorCode::NotFound)?;
        let prev_geom = strip.output.geometry_key();
        mutate(strip)?;
        if strip.output.geometry_key() == prev_geom {
            return Ok(0);
        }
        let affected = strip.columns.len();
        let focused_col_idx = self.focused_column_index_for_output(name);
        self.recompute_output(name, focused_col_idx);
        Ok(affected)
    }

    /// Remove an output, migrating any hosted columns onto the remaining primary output, or
    /// retaining them in detached storage when no outputs remain until one reconnects.
    ///
    /// Returns the list of migrated or detached window IDs.
    pub fn remove_output(&mut self, name: &str) -> Result<Vec<String>, ErrorCode> {
        let removed = self.outputs.remove(name).ok_or(ErrorCode::NotFound)?;
        if self.primary_output.as_deref() == Some(name) {
            self.primary_output = self.outputs.keys().next().cloned();
        }
        let migrated_ids: Vec<String> = removed
            .columns
            .iter()
            .map(|c| c.window_id.clone())
            .collect();
        if let Some(target_name) = self.primary_output.clone() {
            let mut focused_col_idx = None;
            if let Some(target) = self.outputs.get_mut(&target_name) {
                for col in removed.columns {
                    if let Some(meta) = self.windows.get_mut(&col.window_id) {
                        meta.output = Some(target_name.clone());
                    }
                    target.columns.push(col);
                }
                let global_focus_migrated = self
                    .focused_window
                    .as_ref()
                    .is_some_and(|id| migrated_ids.iter().any(|mid| mid == id));
                if global_focus_migrated {
                    target.focused_window = self.focused_window.clone();
                } else if target.focused_window.is_none() {
                    target.focused_window = removed
                        .focused_window
                        .or_else(|| target.columns.first().map(|c| c.window_id.clone()));
                }
                focused_col_idx = target.focused_window.as_deref().and_then(|focused_id| {
                    target
                        .columns
                        .iter()
                        .position(|c| c.window_id == focused_id)
                });
            }
            self.recompute_output(&target_name, focused_col_idx);
        } else {
            let global_focus_detached = self
                .focused_window
                .as_ref()
                .is_some_and(|id| migrated_ids.iter().any(|mid| mid == id));
            if global_focus_detached {
                self.detached_focused = self.focused_window.clone();
            } else if self.detached_focused.is_none() {
                self.detached_focused = removed.focused_window;
            }
            for col in removed.columns {
                if let Some(meta) = self.windows.get_mut(&col.window_id) {
                    meta.output = None;
                    meta.column_index = None;
                    meta.rect = WindowRect::default();
                }
                self.detached_columns.push(col);
            }
        }
        Ok(migrated_ids)
    }

    /// Add a new window as a column on its target (or primary) output, focus it, and scroll it into view.
    pub fn add_window(&mut self, input: WindowInput) -> Result<WindowMeta, ErrorCode> {
        if !valid_sys_entry_id(&input.id) || self.windows.contains_key(&input.id) {
            return Err(ErrorCode::BadRequest);
        }
        let ratio = input
            .width_ratio
            .unwrap_or(self.config.default_column_width);
        if !ratio.is_finite() || !(0.1..=1.0).contains(&ratio) {
            return Err(ErrorCode::BadRequest);
        }
        let target_output = match input.output {
            Some(name) => {
                if !self.outputs.contains_key(&name) {
                    return Err(ErrorCode::NotFound);
                }
                name
            }
            None => self.primary_output.clone().ok_or(ErrorCode::NotFound)?,
        };

        let insert_idx = {
            let strip = self
                .outputs
                .get_mut(&target_output)
                .ok_or(ErrorCode::NotFound)?;
            let idx = strip
                .focused_window
                .as_deref()
                .and_then(|focused_id| {
                    strip
                        .columns
                        .iter()
                        .position(|col| col.window_id == focused_id)
                        .map(|pos| pos + 1)
                })
                .unwrap_or(strip.columns.len());
            strip.columns.insert(
                idx,
                ColumnLayout {
                    window_id: input.id.clone(),
                    width_ratio: ratio,
                    maximized: false,
                    saved_width_ratio: None,
                },
            );
            strip.focused_window = Some(input.id.clone());
            idx
        };

        if let Some(prev_id) = self.focused_window.replace(input.id.clone())
            && let Some(prev) = self.windows.get_mut(&prev_id)
        {
            prev.focused = false;
        }

        let base_privacy = if input.privacy_shield == PrivacyShieldMode::PasswordInput {
            PrivacyShieldMode::Normal
        } else {
            input.privacy_shield
        };
        let meta = WindowMeta {
            id: input.id.clone(),
            app_id: input.app_id,
            title: input.title,
            pid: input.pid,
            cgroup: input.cgroup,
            alan_process: input.alan_process,
            output: Some(target_output.clone()),
            column_index: Some(insert_idx as u32),
            rect: WindowRect::default(),
            focused: true,
            privacy_shield: input.privacy_shield,
        };
        self.explicit_privacy.insert(input.id.clone(), base_privacy);
        self.windows.insert(input.id.clone(), meta);
        self.recompute_output(&target_output, Some(insert_idx));
        self.windows
            .get(&input.id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    /// Remove a window and its column, shifting focus to an adjacent column if it was focused.
    ///
    /// Returns the newly focused window ID (if focus changed or remained on another window).
    pub fn remove_window(&mut self, window_id: &str) -> Result<Option<String>, ErrorCode> {
        let removed_meta = self.windows.remove(window_id).ok_or(ErrorCode::NotFound)?;
        self.explicit_privacy.remove(window_id);
        let mut next_focus_candidate: Option<(String, usize)> = None;

        self.detached_columns.retain(|c| c.window_id != window_id);
        if self.detached_focused.as_deref() == Some(window_id) {
            self.detached_focused = self.detached_columns.first().map(|c| c.window_id.clone());
        }

        if let Some(output_name) = removed_meta.output.as_deref()
            && let Some(strip) = self.outputs.get_mut(output_name)
        {
            if let Some(pos) = strip.columns.iter().position(|c| c.window_id == window_id) {
                strip.columns.remove(pos);
                let next_idx = if strip.columns.is_empty() {
                    None
                } else {
                    Some(pos.min(strip.columns.len() - 1))
                };
                if strip.focused_window.as_deref() == Some(window_id) {
                    strip.focused_window = next_idx.map(|i| strip.columns[i].window_id.clone());
                }
                if let Some(i) = next_idx {
                    next_focus_candidate = Some((output_name.to_string(), i));
                }
            }
            let focused_col_idx = self.focused_column_index_for_output(output_name);
            self.recompute_output(output_name, focused_col_idx);
        }

        if self.focused_window.as_deref() == Some(window_id) {
            self.focused_window = None;
            if let Some((out_name, idx)) = next_focus_candidate
                && let Some(next_id) = self
                    .outputs
                    .get(&out_name)
                    .and_then(|s| s.columns.get(idx))
                    .map(|c| c.window_id.clone())
            {
                self.focused_window = Some(next_id.clone());
                if let Some(meta) = self.windows.get_mut(&next_id) {
                    meta.focused = true;
                }
                self.recompute_output(&out_name, Some(idx));
            } else if let Some((fallback_id, fallback_out)) = self
                .windows
                .values()
                .next()
                .map(|m| (m.id.clone(), m.output.clone()))
            {
                self.focused_window = Some(fallback_id.clone());
                if let Some(meta) = self.windows.get_mut(&fallback_id) {
                    meta.focused = true;
                }
                if let Some(out_name) = fallback_out {
                    if let Some(strip) = self.outputs.get_mut(&out_name) {
                        strip.focused_window = Some(fallback_id.clone());
                    }
                    let idx = self.find_column_index(&out_name, &fallback_id);
                    self.recompute_output(&out_name, idx);
                }
            }
        }

        Ok(self.focused_window.clone())
    }

    /// Focus `window_id` and scroll its output viewport so the column is visible.
    pub fn focus_window(&mut self, window_id: &str) -> Result<(), ErrorCode> {
        let output_name = self
            .windows
            .get(window_id)
            .ok_or(ErrorCode::NotFound)?
            .output
            .clone();

        if let Some(prev_id) = self.focused_window.replace(window_id.to_string())
            && prev_id != window_id
            && let Some(prev) = self.windows.get_mut(&prev_id)
        {
            prev.focused = false;
        }
        if let Some(meta) = self.windows.get_mut(window_id) {
            meta.focused = true;
        }

        if let Some(out_name) = output_name {
            if let Some(strip) = self.outputs.get_mut(&out_name) {
                strip.focused_window = Some(window_id.to_string());
            }
            let idx = self.find_column_index(&out_name, window_id);
            self.recompute_output(&out_name, idx);
        }
        Ok(())
    }

    /// Return the window ID that [`Self::focus_column_delta`] would focus without mutating state.
    pub fn peek_focus_column_delta(&self, delta: i32) -> Option<String> {
        let active_output = self
            .focused_window
            .as_deref()
            .and_then(|id| self.windows.get(id))
            .and_then(|meta| meta.output.clone())
            .or_else(|| self.primary_output.clone())?;
        let strip = self.outputs.get(&active_output)?;
        if strip.columns.is_empty() {
            return None;
        }
        let current = self
            .focused_window
            .as_deref()
            .and_then(|id| strip.columns.iter().position(|c| c.window_id == id))
            .unwrap_or(0);
        let max_idx = strip.columns.len().saturating_sub(1);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            current.saturating_add(delta as usize).min(max_idx)
        };
        Some(strip.columns[next].window_id.clone())
    }

    /// Shift focus horizontally along the active output strip (`-1` previous, `+1` next).
    pub fn focus_column_delta(&mut self, delta: i32) -> Result<Option<String>, ErrorCode> {
        let Some(target_id) = self.peek_focus_column_delta(delta) else {
            return Ok(None);
        };
        self.focus_window(&target_id)?;
        Ok(Some(target_id))
    }

    /// Move `window_id`'s column to 0-based `index` (clamped to strip length) and recompute.
    pub fn move_column(&mut self, window_id: &str, index: u32) -> Result<u32, ErrorCode> {
        let output_name = self
            .windows
            .get(window_id)
            .ok_or(ErrorCode::NotFound)?
            .output
            .clone()
            .ok_or(ErrorCode::NotFound)?;

        let dest = {
            let strip = self
                .outputs
                .get_mut(&output_name)
                .ok_or(ErrorCode::NotFound)?;
            let from = strip
                .columns
                .iter()
                .position(|c| c.window_id == window_id)
                .ok_or(ErrorCode::NotFound)?;
            let max_idx = strip.columns.len().saturating_sub(1);
            let dest = (index as usize).min(max_idx);
            let col = strip.columns.remove(from);
            strip.columns.insert(dest, col);
            dest
        };
        self.recompute_output(&output_name, Some(dest));
        Ok(dest as u32)
    }

    /// Set a column's proportional width (`0.1..=1.0`), clearing any maximized state.
    pub fn resize_column(&mut self, window_id: &str, ratio: f32) -> Result<(), ErrorCode> {
        if !ratio.is_finite() || !(0.1..=1.0).contains(&ratio) {
            return Err(ErrorCode::BadRequest);
        }
        let output_name = self
            .windows
            .get(window_id)
            .ok_or(ErrorCode::NotFound)?
            .output
            .clone()
            .ok_or(ErrorCode::NotFound)?;

        let idx = {
            let strip = self
                .outputs
                .get_mut(&output_name)
                .ok_or(ErrorCode::NotFound)?;
            let idx = strip
                .columns
                .iter()
                .position(|c| c.window_id == window_id)
                .ok_or(ErrorCode::NotFound)?;
            let col = &mut strip.columns[idx];
            col.maximized = false;
            col.saved_width_ratio = None;
            col.width_ratio = ratio;
            idx
        };
        self.recompute_output(&output_name, Some(idx));
        Ok(())
    }

    /// Toggle a column between full usable viewport width and its prior proportional width.
    pub fn toggle_maximize(&mut self, window_id: &str) -> Result<bool, ErrorCode> {
        let output_name = self
            .windows
            .get(window_id)
            .ok_or(ErrorCode::NotFound)?
            .output
            .clone()
            .ok_or(ErrorCode::NotFound)?;

        let (idx, maximized) = {
            let strip = self
                .outputs
                .get_mut(&output_name)
                .ok_or(ErrorCode::NotFound)?;
            let idx = strip
                .columns
                .iter()
                .position(|c| c.window_id == window_id)
                .ok_or(ErrorCode::NotFound)?;
            let col = &mut strip.columns[idx];
            if col.maximized {
                col.maximized = false;
                col.width_ratio = col
                    .saved_width_ratio
                    .take()
                    .unwrap_or(self.config.default_column_width);
            } else {
                col.saved_width_ratio = Some(col.width_ratio);
                col.maximized = true;
            }
            (idx, col.maximized)
        };
        self.recompute_output(&output_name, Some(idx));
        Ok(maximized)
    }

    /// Scroll `window_id`'s output strip so its column is fully visible without altering focus.
    pub fn scroll_to(&mut self, window_id: &str) -> Result<i32, ErrorCode> {
        let output_name = self
            .windows
            .get(window_id)
            .ok_or(ErrorCode::NotFound)?
            .output
            .clone()
            .ok_or(ErrorCode::NotFound)?;
        let idx = self
            .find_column_index(&output_name, window_id)
            .ok_or(ErrorCode::NotFound)?;
        self.recompute_output(&output_name, Some(idx));
        Ok(self
            .outputs
            .get(&output_name)
            .map_or(0, |s| s.scroll_offset))
    }

    /// Update a window's Privacy Shield posture via shell `ctl`, rejecting `PasswordInput`
    /// forgery and `PasswordInput` downgrades.
    pub fn set_privacy_shield(
        &mut self,
        window_id: &str,
        mode: PrivacyShieldMode,
    ) -> Result<(), ErrorCode> {
        if mode == PrivacyShieldMode::PasswordInput {
            return Err(ErrorCode::BadRequest);
        }
        let meta = self.windows.get_mut(window_id).ok_or(ErrorCode::NotFound)?;
        if meta.privacy_shield == PrivacyShieldMode::PasswordInput {
            return Err(ErrorCode::NoAccess);
        }
        meta.privacy_shield = mode;
        self.explicit_privacy.insert(window_id.to_string(), mode);
        Ok(())
    }

    /// Compositor-owned hook entering or leaving `PrivacyShieldMode::PasswordInput` (e.g. from
    /// `zwp_text_input_v3` content-purpose attestation in Step 4).
    ///
    /// When `active` transitions to `false`, restores the window's prior explicit privacy posture
    /// (`Sensitive` or `Normal`) rather than silently downgrading `Sensitive` to `Normal`.
    pub fn set_compositor_password_input(
        &mut self,
        window_id: &str,
        active: bool,
    ) -> Result<PrivacyShieldMode, ErrorCode> {
        let restored = self
            .explicit_privacy
            .get(window_id)
            .copied()
            .unwrap_or(PrivacyShieldMode::Normal);
        let meta = self.windows.get_mut(window_id).ok_or(ErrorCode::NotFound)?;
        meta.privacy_shield = if active {
            PrivacyShieldMode::PasswordInput
        } else if meta.privacy_shield == PrivacyShieldMode::PasswordInput {
            restored
        } else {
            meta.privacy_shield
        };
        Ok(meta.privacy_shield)
    }

    /// Currently focused window ID across all outputs.
    pub fn focused_window(&self) -> Option<&str> {
        self.focused_window.as_deref()
    }

    /// Number of registered windows.
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Sorted list of all window IDs.
    pub fn window_ids(&self) -> Vec<String> {
        self.windows.keys().cloned().collect()
    }

    /// Window IDs currently held in detached storage awaiting output reconnection.
    pub fn detached_window_ids(&self) -> Vec<String> {
        self.detached_columns
            .iter()
            .map(|c| c.window_id.clone())
            .collect()
    }

    /// Window IDs currently hosted on `output_name` in strip order.
    pub fn output_window_ids(&self, output_name: &str) -> Vec<String> {
        self.outputs
            .get(output_name)
            .map(|strip| strip.columns.iter().map(|c| c.window_id.clone()).collect())
            .unwrap_or_default()
    }

    /// Look up one window's current metadata and computed logical rectangle.
    pub fn window(&self, window_id: &str) -> Option<&WindowMeta> {
        self.windows.get(window_id)
    }

    /// Primary output name, if at least one output is registered.
    pub fn primary_output(&self) -> Option<&str> {
        self.primary_output.as_deref()
    }

    /// Sorted list of registered output names.
    pub fn output_names(&self) -> Vec<String> {
        self.outputs.keys().cloned().collect()
    }

    /// Look up one [`OutputStrip`] by name.
    pub fn output_strip(&self, name: &str) -> Option<&OutputStrip> {
        self.outputs.get(name)
    }

    /// Project all registered outputs into sorted [`DisplayOutputMeta`] records.
    pub fn display_outputs(&self) -> Vec<DisplayOutputMeta> {
        self.outputs
            .values()
            .map(|strip| strip.output.to_display_meta())
            .collect()
    }

    /// Mutable access to every registered output's DPMS flag (`dpms all on|off`).
    pub fn set_all_dpms(&mut self, on: bool) {
        for strip in self.outputs.values_mut() {
            strip.output.dpms_on = Some(on);
        }
    }

    fn find_column_index(&self, output_name: &str, window_id: &str) -> Option<usize> {
        self.outputs
            .get(output_name)?
            .columns
            .iter()
            .position(|c| c.window_id == window_id)
    }

    /// Update `app_id` and/or `title` on an already-mapped window.
    ///
    /// Returns `Ok(true)` if either field changed, `Ok(false)` if unchanged.
    pub fn update_window_identity(
        &mut self,
        window_id: &str,
        app_id: Option<String>,
        title: Option<String>,
    ) -> Result<bool, ErrorCode> {
        let meta = self.windows.get_mut(window_id).ok_or(ErrorCode::NotFound)?;
        let mut changed = false;
        if let Some(next_app) = app_id
            && meta.app_id != next_app
        {
            meta.app_id = next_app;
            changed = true;
        }
        if let Some(next_title) = title
            && meta.title != next_title
        {
            meta.title = next_title;
            changed = true;
        }
        Ok(changed)
    }

    /// Snapshot `(window_id, rect, focused)` for every mapped window in deterministic order.
    pub fn window_geometries(&self) -> Vec<(String, WindowRect, bool)> {
        self.windows
            .iter()
            .map(|(id, meta)| {
                let focused = self.focused_window.as_deref() == Some(id.as_str());
                (id.clone(), meta.rect, focused)
            })
            .collect()
    }

    /// Snapshot `(window_id, owning_output, rect, focused)` for every mapped window.
    pub fn window_render_geometries(&self) -> Vec<(String, Option<String>, WindowRect, bool)> {
        self.windows
            .iter()
            .map(|(id, meta)| {
                let focused = self.focused_window.as_deref() == Some(id.as_str());
                (id.clone(), meta.output.clone(), meta.rect, focused)
            })
            .collect()
    }

    fn focused_column_index_for_output(&self, output_name: &str) -> Option<usize> {
        let strip = self.outputs.get(output_name)?;
        if let Some(global_id) = self.focused_window.as_deref()
            && let Some(idx) = strip.columns.iter().position(|c| c.window_id == global_id)
        {
            return Some(idx);
        }
        strip
            .focused_window
            .as_deref()
            .and_then(|local_id| strip.columns.iter().position(|c| c.window_id == local_id))
    }

    /// Return the current `wlr-layer-shell-v1` exclusive-zone edge insets for `output_name`.
    pub fn output_exclusive_insets(&self, output_name: &str) -> ExclusiveInsets {
        self.outputs
            .get(output_name)
            .map(|strip| strip.exclusive_insets)
            .unwrap_or_default()
    }

    /// Update the `wlr-layer-shell-v1` exclusive-zone edge insets for `output_name` and
    /// recompute column geometry if changed.
    pub fn set_output_exclusive_insets(
        &mut self,
        output_name: &str,
        insets: ExclusiveInsets,
    ) -> bool {
        let Some(strip) = self.outputs.get_mut(output_name) else {
            return false;
        };
        if strip.exclusive_insets == insets {
            return false;
        }
        strip.exclusive_insets = insets;
        let focus_idx = self.focused_column_index_for_output(output_name);
        self.recompute_output(output_name, focus_idx);
        true
    }

    /// Deterministically recompute column strip positions, viewport `scroll_offset`, and
    /// logical [`WindowRect`] values for every window on `output_name`.
    fn recompute_output(&mut self, output_name: &str, ensure_visible_col: Option<usize>) {
        let gap = self.config.gap_px;
        let Some(strip) = self.outputs.get_mut(output_name) else {
            return;
        };
        let (full_w, full_h) = strip.output.logical_size();
        let insets = strip.exclusive_insets;
        let vp_w = full_w
            .saturating_sub(insets.left.saturating_add(insets.right))
            .max(1);
        let vp_h = full_h
            .saturating_sub(insets.top.saturating_add(insets.bottom))
            .max(1);
        let usable_w = vp_w.saturating_sub(gap.saturating_mul(2)).max(1);
        let usable_h = vp_h.saturating_sub(gap.saturating_mul(2)).max(1);

        let mut spans: Vec<(i32, u32)> = Vec::with_capacity(strip.columns.len());
        let mut cursor: i32 = gap as i32;
        for col in &strip.columns {
            let col_w = if col.maximized {
                usable_w
            } else {
                (f64::from(usable_w) * f64::from(col.width_ratio))
                    .round()
                    .clamp(1.0, f64::from(usable_w)) as u32
            };
            spans.push((cursor, col_w));
            cursor = cursor.saturating_add(col_w as i32 + gap as i32);
        }

        let total_width = if spans.is_empty() { 0 } else { cursor };
        let max_scroll = total_width.saturating_sub(vp_w as i32).max(0);
        let mut scroll = strip.scroll_offset.clamp(0, max_scroll);

        if let Some(target_idx) = ensure_visible_col
            && let Some(&(strip_x, col_w)) = spans.get(target_idx)
        {
            let col_left = strip_x.saturating_sub(gap as i32);
            let col_right = strip_x.saturating_add(col_w as i32 + gap as i32);
            let view_right = scroll.saturating_add(vp_w as i32);
            if col_left < scroll {
                scroll = col_left;
            } else if col_right > view_right {
                if col_right.saturating_sub(col_left) > vp_w as i32 {
                    scroll = col_left;
                } else {
                    scroll = col_right.saturating_sub(vp_w as i32);
                }
            }
            scroll = scroll.clamp(0, max_scroll);
        }
        strip.scroll_offset = scroll;

        let origin_x = strip.output.logical_x.saturating_add(insets.left as i32);
        let origin_y = strip.output.logical_y.saturating_add(insets.top as i32);
        let updates: Vec<(String, u32, WindowRect)> = strip
            .columns
            .iter()
            .zip(spans.iter())
            .enumerate()
            .map(|(idx, (col, &(strip_x, col_w)))| {
                let rect = WindowRect {
                    x: origin_x.saturating_add(strip_x.saturating_sub(scroll)),
                    y: origin_y.saturating_add(gap as i32),
                    width: col_w,
                    height: usable_h,
                };
                (col.window_id.clone(), idx as u32, rect)
            })
            .collect();

        for (win_id, col_idx, rect) in updates {
            if let Some(meta) = self.windows.get_mut(&win_id) {
                meta.output = Some(output_name.to_string());
                meta.column_index = Some(col_idx);
                meta.rect = rect;
            }
        }
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
