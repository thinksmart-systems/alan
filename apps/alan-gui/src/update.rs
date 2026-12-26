//! Software update state machine and CLI bridge for `Alan.app`.
//!
//! Delegates manifest verification, SHA-256 checks, channel persistence, and
//! atomic CLI + `Alan.app` installation to `alan update` so the GUI never
//! duplicates release logic.

mod idle;
mod stream;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nsh_core::prelude::*;
use serde::Deserialize;

use crate::cli_bridge::run_alan_sync;
use crate::state::Store;

pub use idle::{IDLE_DEBOUNCE, format_blocker_summary, idle_blockers, is_globally_idle};

pub const ALAN_WEBSITE_URL: &str = "https://alanworks.app";
pub const ALAN_GITHUB_URL: &str = "https://github.com/thinksmart-systems/alan";
pub const ALAN_RELEASES_URL: &str = "https://github.com/thinksmart-systems/alan/releases";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseChannel {
    #[default]
    Stable,
    Beta,
}

impl ReleaseChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Beta => "Beta",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            _ => None,
        }
    }
}

/// User-configured update policy persisted in `GuiPrefs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdatePolicy {
    #[default]
    Manual,
    AutoWhenIdle,
}

impl UpdatePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AutoWhenIdle => "auto_when_idle",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::AutoWhenIdle => "Auto when idle",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "manual" => Some(Self::Manual),
            "auto_when_idle" | "auto-when-idle" => Some(Self::AutoWhenIdle),
            _ => None,
        }
    }
}

/// Unified presentation phase for the top-right Update popover heading and actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatePopoverPhase {
    Applying,
    Checking,
    DeferredRestart,
    ReadyToRestart,
    Failed,
    DeferredUpdate,
    Available,
    UpToDate,
}

/// Next step produced by evaluating the idle-safe auto-update state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleUpdateAction {
    None,
    Wait(Duration),
    StartApply,
    TriggerRestart,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ChannelReport {
    pub channel: String,
    #[serde(default)]
    pub binary_version: Option<String>,
    #[serde(default)]
    pub switch_pending: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct UpdateReport {
    pub channel: String,
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub target_version: String,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub updated: bool,
    #[serde(default)]
    pub app_current_version: Option<String>,
    #[serde(default)]
    pub app_update_available: bool,
    #[serde(default)]
    pub app_updated: bool,
    #[serde(default)]
    pub app_path: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
}

impl UpdateReport {
    pub fn has_available_update(&self) -> bool {
        self.update_available || self.app_update_available
    }

    pub fn was_updated(&self) -> bool {
        self.updated || self.app_updated
    }

    pub fn effective_current_version(&self) -> Option<&str> {
        self.app_current_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                let trimmed = self.current_version.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateNotice {
    pub latest_version: String,
    pub channel: ReleaseChannel,
    pub release_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateState {
    pub policy: UpdatePolicy,
    pub channel: ReleaseChannel,
    pub current_version: String,
    pub check_seq: u64,
    pub channel_seq: u64,
    pub channel_switching: bool,
    pub pending_channel: Option<ReleaseChannel>,
    pub checking: bool,
    pub applying: bool,
    /// Optional determinate progress percentage (`0..=100`) while `applying` is true.
    pub progress_percent: Option<u8>,
    /// Human-readable phase label while `applying` is true.
    pub progress_stage: Option<String>,
    pub notice: Option<UpdateNotice>,
    pub applied_version: Option<String>,
    pub applied_app_path: Option<PathBuf>,
    pub pending_relaunch_bundle: Option<PathBuf>,
    pub last_error: Option<String>,
    /// One-time "Update when idle" deferred request (works under `Manual` too).
    pub deferred_when_idle: bool,
    /// True while an install triggered by auto/deferred update is in flight.
    pub auto_apply_in_flight: bool,
    /// True when an auto/deferred install completed and restart is waiting for idle.
    pub pending_auto_restart: bool,
    /// When the current continuous globally-idle quiet window began.
    pub idle_since: Option<Instant>,
    /// Version explicitly cancelled by the user under `AutoWhenIdle`.
    pub auto_paused_version: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            policy: UpdatePolicy::Manual,
            channel: ReleaseChannel::Stable,
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            check_seq: 0,
            channel_seq: 0,
            channel_switching: false,
            pending_channel: None,
            checking: false,
            applying: false,
            progress_percent: None,
            progress_stage: None,
            notice: None,
            applied_version: None,
            applied_app_path: None,
            pending_relaunch_bundle: None,
            last_error: None,
            deferred_when_idle: false,
            auto_apply_in_flight: false,
            pending_auto_restart: false,
            idle_since: None,
            auto_paused_version: None,
        }
    }
}

impl UpdateState {
    pub fn apply_channel_report(&mut self, report: &ChannelReport) {
        if let Some(ch) = ReleaseChannel::parse(&report.channel) {
            self.channel = ch;
        }
        if let Some(ver) = report
            .binary_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            self.current_version = ver.to_owned();
        }
    }

    /// True when an available update should auto-apply once globally idle.
    pub fn wants_idle_apply(&self) -> bool {
        let Some(notice) = &self.notice else {
            return false;
        };
        if self.applied_version.is_some() || self.last_error.is_some() {
            return false;
        }
        self.deferred_when_idle
            || (self.policy == UpdatePolicy::AutoWhenIdle
                && self.auto_paused_version.as_deref() != Some(notice.latest_version.as_str()))
    }

    /// True when an update or restart is currently deferred waiting for global idle.
    pub fn is_deferred_update(&self) -> bool {
        if self.applying {
            return false;
        }
        self.pending_auto_restart || self.wants_idle_apply()
    }

    /// True when the reactive idle monitor should observe global activity.
    pub fn wants_idle_monitoring(&self) -> bool {
        self.auto_apply_in_flight || self.pending_auto_restart || self.wants_idle_apply()
    }

    /// Queue a one-time deferred update or restart for when Alan becomes globally idle.
    pub fn queue_deferred_update(&mut self) {
        self.last_error = None;
        self.auto_paused_version = None;
        if self.applied_version.is_some() {
            self.pending_auto_restart = true;
        } else if self.notice.is_some() {
            self.deferred_when_idle = true;
        }
    }

    /// Cancel any pending deferred update or auto-restart.
    pub fn cancel_deferred_update(&mut self) {
        self.deferred_when_idle = false;
        self.auto_apply_in_flight = false;
        self.pending_auto_restart = false;
        self.idle_since = None;
        if self.policy == UpdatePolicy::AutoWhenIdle {
            self.auto_paused_version = self
                .applied_version
                .clone()
                .or_else(|| self.notice.as_ref().map(|n| n.latest_version.clone()));
        }
    }

    /// Advance the idle-safe auto-update state machine.
    ///
    /// Returns `(action, state_mutated)`.
    pub fn step_idle_update(
        &mut self,
        globally_idle: bool,
        now: Instant,
        debounce: Duration,
    ) -> (IdleUpdateAction, bool) {
        if !globally_idle {
            let mutated = self.idle_since.take().is_some();
            return (IdleUpdateAction::None, mutated);
        }
        if self.applying {
            if self.idle_since.is_none() {
                self.idle_since = Some(now);
                return (IdleUpdateAction::None, true);
            }
            return (IdleUpdateAction::None, false);
        }
        if self.checking || self.channel_switching {
            return (IdleUpdateAction::None, false);
        }
        if self.applied_version.is_some() && self.pending_auto_restart {
            return match self.idle_since {
                Some(since) => {
                    let elapsed = now.saturating_duration_since(since);
                    if elapsed >= debounce {
                        self.pending_auto_restart = false;
                        self.deferred_when_idle = false;
                        self.idle_since = None;
                        (IdleUpdateAction::TriggerRestart, true)
                    } else {
                        (IdleUpdateAction::Wait(debounce - elapsed), false)
                    }
                }
                None => {
                    self.idle_since = Some(now);
                    (IdleUpdateAction::Wait(debounce), true)
                }
            };
        }
        if self.wants_idle_apply() {
            return match self.idle_since {
                Some(since) => {
                    let elapsed = now.saturating_duration_since(since);
                    if elapsed >= debounce {
                        (IdleUpdateAction::StartApply, false)
                    } else {
                        (IdleUpdateAction::Wait(debounce - elapsed), false)
                    }
                }
                None => {
                    self.idle_since = Some(now);
                    (IdleUpdateAction::Wait(debounce), true)
                }
            };
        }
        let mutated = self.idle_since.take().is_some();
        (IdleUpdateAction::None, mutated)
    }

    /// Queue a serialized channel switch. Returns `Some((seq, channel))` when the
    /// caller should spawn persistence immediately, or `None` if already in flight.
    pub fn request_channel_switch(
        &mut self,
        channel: ReleaseChannel,
    ) -> Option<(u64, ReleaseChannel)> {
        self.check_seq = self.check_seq.wrapping_add(1);
        self.channel_seq = self.channel_seq.wrapping_add(1);
        self.checking = false;
        self.channel = channel;
        self.notice = None;
        self.deferred_when_idle = false;
        self.pending_auto_restart = false;
        self.idle_since = None;
        self.auto_paused_version = None;
        self.last_error = None;
        if self.channel_switching {
            self.pending_channel = Some(channel);
            None
        } else {
            self.channel_switching = true;
            self.pending_channel = None;
            Some((self.channel_seq, channel))
        }
    }

    /// Complete one serialized channel persistence call.
    /// Returns `Ok(Some((seq, next_channel)))` when a queued switch must run next,
    /// `Ok(None)` when this completion is the latest and ready to check for updates,
    /// or `Err(msg)` when persistence failed and no newer switch superseded it.
    pub fn finish_channel_switch(
        &mut self,
        req_seq: u64,
        outcome: Result<ChannelReport, String>,
    ) -> Result<Option<(u64, ReleaseChannel)>, String> {
        if let Some(next) = self.pending_channel.take() {
            return Ok(Some((self.channel_seq, next)));
        }
        self.channel_switching = false;
        if self.channel_seq != req_seq {
            return Ok(None);
        }
        match outcome {
            Ok(report) => {
                self.apply_channel_report(&report);
                Ok(None)
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Apply a completed update check result if its sequence number and channel still match.
    /// Returns an optional toast `(message, ok)` to surface to the user.
    pub fn apply_check_outcome(
        &mut self,
        req_seq: u64,
        target_channel: ReleaseChannel,
        notify_when_up_to_date: bool,
        outcome: Result<UpdateReport, String>,
    ) -> Option<(String, bool)> {
        if self.check_seq != req_seq {
            return None;
        }
        self.checking = false;
        match outcome {
            Ok(report) => {
                if self.channel != target_channel {
                    return None;
                }
                if let Some(ch) = ReleaseChannel::parse(&report.channel) {
                    self.channel = ch;
                }
                if let Some(cur) = report.effective_current_version() {
                    self.current_version = cur.to_owned();
                }
                self.last_error = None;
                if report.has_available_update() && !report.target_version.trim().is_empty() {
                    let ch = ReleaseChannel::parse(&report.channel).unwrap_or(self.channel);
                    if self.auto_paused_version.as_deref() != Some(report.target_version.as_str()) {
                        self.auto_paused_version = None;
                    }
                    self.notice = Some(UpdateNotice {
                        latest_version: report.target_version,
                        channel: ch,
                        release_url: report.release_url,
                    });
                    // The top-right Update pill surfaces availability calmly without toast spam.
                    None
                } else {
                    self.notice = None;
                    self.deferred_when_idle = false;
                    self.idle_since = None;
                    notify_when_up_to_date.then(|| {
                        (
                            format!(
                                "Up to date on {} channel (v{})",
                                self.channel.as_str(),
                                self.current_version
                            ),
                            true,
                        )
                    })
                }
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                notify_when_up_to_date.then(|| (format!("Update check failed: {err}"), false))
            }
        }
    }

    /// Apply a completed update install result. Returns a toast `(message, ok)`.
    pub fn apply_install_outcome(
        &mut self,
        outcome: Result<UpdateReport, String>,
    ) -> (String, bool) {
        self.applying = false;
        self.progress_percent = None;
        self.progress_stage = None;
        let was_auto = self.auto_apply_in_flight;
        self.auto_apply_in_flight = false;
        match outcome {
            Ok(report) => {
                if let Some(ch) = ReleaseChannel::parse(&report.channel) {
                    self.channel = ch;
                }
                if let Some(cur) = report.effective_current_version() {
                    self.current_version = cur.to_owned();
                }
                self.notice = None;
                self.deferred_when_idle = false;
                self.last_error = None;
                if report.was_updated() {
                    let target = if report.target_version.trim().is_empty() {
                        self.current_version.clone()
                    } else {
                        report.target_version.clone()
                    };
                    self.applied_version = Some(target.clone());
                    self.applied_app_path = report.app_path.map(PathBuf::from);
                    if was_auto {
                        self.pending_auto_restart = true;
                        (
                            format!(
                                "Installed Alan v{} ({}) — restarting when idle…",
                                target,
                                self.channel.as_str()
                            ),
                            true,
                        )
                    } else {
                        (
                            format!(
                                "Installed Alan v{} ({}) — click Restart to apply",
                                target,
                                self.channel.as_str()
                            ),
                            true,
                        )
                    }
                } else {
                    self.pending_auto_restart = false;
                    self.idle_since = None;
                    (
                        format!(
                            "Already running the latest version (v{})",
                            self.current_version
                        ),
                        true,
                    )
                }
            }
            Err(err) => {
                self.deferred_when_idle = false;
                self.pending_auto_restart = false;
                self.idle_since = None;
                self.last_error = Some(err.clone());
                (format!("Update install failed: {err}"), false)
            }
        }
    }

    /// True when the top-right System Bar Update pill should be shown.
    pub fn has_pill(&self) -> bool {
        self.applied_version.is_some()
            || self.applying
            || self.notice.is_some()
            || self.last_error.is_some()
    }

    /// Unified popover phase (checks `last_error` before `notice` so failed installs show Failed).
    pub fn popover_phase(&self) -> UpdatePopoverPhase {
        if self.applying {
            UpdatePopoverPhase::Applying
        } else if self.checking {
            UpdatePopoverPhase::Checking
        } else if self.applied_version.is_some() {
            if self.pending_auto_restart {
                UpdatePopoverPhase::DeferredRestart
            } else {
                UpdatePopoverPhase::ReadyToRestart
            }
        } else if self.last_error.is_some() {
            UpdatePopoverPhase::Failed
        } else if self.notice.is_some() {
            if self.is_deferred_update() {
                UpdatePopoverPhase::DeferredUpdate
            } else {
                UpdatePopoverPhase::Available
            }
        } else {
            UpdatePopoverPhase::UpToDate
        }
    }

    /// Concise single-line status for `Settings -> General -> Current version`.
    pub fn compact_version_status(&self) -> String {
        if let Some(ver) = &self.applied_version {
            format!("v{} · v{ver} ready to restart", self.current_version)
        } else if self.applying {
            if let Some(pct) = self.progress_percent {
                format!("v{} · Updating ({pct}%)", self.current_version)
            } else {
                format!("v{} · Updating…", self.current_version)
            }
        } else if self.checking {
            format!("v{} · Checking…", self.current_version)
        } else if self.last_error.is_some() {
            if self.notice.is_some() {
                format!("v{} · Update failed", self.current_version)
            } else {
                format!("v{} · Check failed", self.current_version)
            }
        } else if let Some(n) = &self.notice {
            format!(
                "v{} · v{} available",
                self.current_version, n.latest_version
            )
        } else {
            format!("v{} · Up to date", self.current_version)
        }
    }

    pub fn subtitle(&self) -> String {
        if let Some(ver) = &self.applied_version {
            if self.pending_auto_restart {
                format!("v{ver} installed — waiting for idle to restart")
            } else {
                crate::platform_chrome::PlatformChrome::current().restart_to_apply_copy(ver)
            }
        } else if self.applying {
            self.progress_stage
                .clone()
                .unwrap_or_else(|| "Updating Alan…".into())
        } else if self.checking {
            format!("Checking {} channel for updates…", self.channel.as_str())
        } else if let Some(err) = &self.last_error {
            if self.notice.is_some() {
                format!("v{} · update failed: {err}", self.current_version)
            } else {
                format!("v{} · last check failed: {err}", self.current_version)
            }
        } else if let Some(n) = &self.notice {
            if self.is_deferred_update() {
                format!(
                    "v{} · v{} queued for idle ({} channel)",
                    self.current_version,
                    n.latest_version,
                    n.channel.as_str()
                )
            } else {
                format!(
                    "v{} · v{} available on {} channel",
                    self.current_version,
                    n.latest_version,
                    n.channel.as_str()
                )
            }
        } else {
            format!(
                "v{} · {} channel",
                self.current_version,
                self.channel.as_str()
            )
        }
    }
}

pub fn fetch_channel_sync() -> Result<ChannelReport> {
    let out = run_alan_sync(&["update", "channel", "--json"])?;
    serde_json::from_str(&out).context("decode `alan update channel --json`")
}

pub fn set_channel_sync(channel: ReleaseChannel) -> Result<ChannelReport> {
    let out = run_alan_sync(&["update", "channel", channel.as_str(), "--json"])?;
    serde_json::from_str(&out).context("decode `alan update channel <ch> --json`")
}

pub fn check_update_sync(channel: ReleaseChannel) -> Result<UpdateReport> {
    let out = run_alan_sync(&["update", "--channel", channel.as_str(), "--check", "--json"])?;
    serde_json::from_str(&out).context("decode `alan update --check --json`")
}

fn update_check_disabled_by_env() -> bool {
    std::env::var("ALAN_NO_UPDATE_CHECK")
        .ok()
        .is_some_and(|raw| {
            let trimmed = raw.trim();
            !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
        })
}

pub fn resolve_target_app_bundle(
    reported: Option<&Path>,
    current_exe: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = reported
        && path.exists()
    {
        return Some(path.to_path_buf());
    }
    if let Some(exe) = current_exe {
        for anc in exe.ancestors() {
            if anc.extension().is_some_and(|ext| ext == "app") && anc.exists() {
                return Some(anc.to_path_buf());
            }
        }
    }
    let system_app = PathBuf::from("/Applications/Alan.app");
    if system_app.exists() {
        return Some(system_app);
    }
    home.map(|h| h.join("Applications/Alan.app"))
        .filter(|p| p.exists())
}

pub fn open_external_url(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = url;
    }
}

fn relaunch_app_bundle(bundle: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 0.4 && /usr/bin/open -n \"$1\"")
            .arg("_")
            .arg(bundle)
            .spawn()
            .context("spawn relaunch helper")?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle;
        anyhow::bail!("app relaunch is only supported on macOS");
    }
}

impl Store {
    pub fn open_update_popover(self) {
        self.desktop.scope_open.set(false);
        self.desktop.agents_monitor.set(false);
        self.desktop.menu.set(Some("Update"));
    }

    pub fn close_update_popover(self) {
        if self.desktop.menu.get_untracked() == Some("Update") {
            self.desktop.menu.set(None);
        }
    }

    pub fn toggle_update_popover(self) {
        self.desktop.scope_open.set(false);
        self.desktop.agents_monitor.set(false);
        self.desktop
            .menu
            .update(|m| *m = (*m != Some("Update")).then_some("Update"));
    }

    /// Load persisted release channel + version on startup, and run a passive
    /// network check unless disabled by `ALAN_NO_UPDATE_CHECK`.
    pub fn start_update_bootstrap(self) {
        let passive_disabled = update_check_disabled_by_env();
        Owner::detached().run(move || {
            drop(spawn(async move {
                if let Ok(Ok(report)) = blocking(fetch_channel_sync).await {
                    self.update.update(|st| {
                        // Never overwrite a manual channel switch made while bootstrap was loading.
                        if st.channel_seq == 0 && !st.channel_switching {
                            st.apply_channel_report(&report);
                        }
                    });
                }
                if !passive_disabled {
                    self.start_update_check(false);
                }
            }));
        });
    }

    pub fn start_update_check(self, notify_when_up_to_date: bool) {
        let (applying, checking, channel) = self
            .update
            .with_untracked(|st| (st.applying, st.checking, st.channel));
        if applying {
            if notify_when_up_to_date {
                self.toast
                    .set(Some(("Update install already in progress…".into(), true)));
            }
            return;
        }
        if checking {
            if notify_when_up_to_date {
                self.toast
                    .set(Some(("Update check already in progress…".into(), true)));
            }
            return;
        }
        let mut req_seq = 0;
        self.update.update(|st| {
            st.check_seq = st.check_seq.wrapping_add(1);
            req_seq = st.check_seq;
            st.checking = true;
            st.last_error = None;
        });
        if notify_when_up_to_date {
            self.toast.set(Some((
                format!("Checking {} channel for updates…", channel.as_str()),
                true,
            )));
        }
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || check_update_sync(channel)).await;
                let flat = match res {
                    Ok(Ok(report)) => Ok(report),
                    Ok(Err(err)) => Err(format!("{err:#}")),
                    Err(err) => Err(format!("{err}")),
                };
                let mut toast = None;
                self.update.update(|st| {
                    toast = st.apply_check_outcome(req_seq, channel, notify_when_up_to_date, flat);
                });
                if let Some(msg) = toast {
                    self.toast.set(Some(msg));
                }
            }));
        });
    }

    pub fn switch_update_channel(self, channel: ReleaseChannel) {
        let (applying, current) = self.update.with_untracked(|st| (st.applying, st.channel));
        if applying {
            self.toast.set(Some((
                "Update install in progress — please wait before switching channels…".into(),
                true,
            )));
            return;
        }
        if current == channel {
            return;
        }
        let mut to_run = None;
        self.update.update(|st| {
            to_run = st.request_channel_switch(channel);
        });
        if let Some((req_seq, target)) = to_run {
            self.spawn_channel_persist(req_seq, target);
        }
    }

    fn spawn_channel_persist(self, req_seq: u64, channel: ReleaseChannel) {
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || set_channel_sync(channel)).await;
                let flat = match res {
                    Ok(Ok(report)) => Ok(report),
                    Ok(Err(err)) => Err(format!("{err:#}")),
                    Err(err) => Err(format!("{err}")),
                };
                let mut next_step = Ok(None);
                self.update.update(|st| {
                    next_step = st.finish_channel_switch(req_seq, flat);
                });
                match next_step {
                    Ok(Some((next_seq, next_ch))) => {
                        self.spawn_channel_persist(next_seq, next_ch);
                    }
                    Ok(None) => {
                        self.start_update_check(true);
                    }
                    Err(msg) => {
                        self.toast
                            .set(Some((format!("Failed to switch channel: {msg}"), false)));
                    }
                }
            }));
        });
    }

    pub fn start_update_apply(self) {
        self.start_update_apply_internal(false);
    }

    pub(super) fn start_update_apply_internal(self, auto: bool) {
        let (applying, checking, channel) = self
            .update
            .with_untracked(|st| (st.applying, st.checking, st.channel));
        if applying {
            return;
        }
        if checking {
            if !auto {
                self.toast
                    .set(Some(("Checking for updates, please wait…".into(), true)));
            }
            return;
        }
        self.update.update(|st| {
            st.check_seq = st.check_seq.wrapping_add(1);
            st.applying = true;
            st.progress_percent = None;
            st.progress_stage = Some("Preparing update…".into());
            st.auto_apply_in_flight = auto;
            if !auto {
                st.deferred_when_idle = false;
                st.pending_auto_restart = false;
                st.idle_since = None;
            }
            st.last_error = None;
        });
        Owner::detached().run(move || {
            drop(spawn(async move {
                let (tx, mut rx) = tokio::sync::watch::channel(None);
                let task = blocking(move || stream::install(channel, tx));
                // Drain the last progress notification before publishing the terminal result.
                while rx.changed().await.is_ok() {
                    if let Some(progress) = rx.borrow_and_update().as_ref() {
                        self.update.update(|st| progress.apply(st));
                    }
                }
                let res = task.await;
                let flat = match res {
                    Ok(Ok(report)) => Ok(report),
                    Ok(Err(err)) => Err(format!("{err:#}")),
                    Err(err) => Err(format!("{err}")),
                };
                let mut toast = (String::new(), true);
                self.update.update(|st| {
                    toast = st.apply_install_outcome(flat);
                });
                self.toast.set(Some(toast));
            }));
        });
    }

    pub fn restart_after_update(self) {
        let chrome = crate::platform_chrome::PlatformChrome::current();
        if !chrome.supports_app_bundle_relaunch {
            self.toast
                .set(Some((chrome.manual_relaunch_copy().into(), true)));
            return;
        }
        let reported = self.update.with_untracked(|st| st.applied_app_path.clone());
        let current_exe = std::env::current_exe().ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(bundle) =
            resolve_target_app_bundle(reported.as_deref(), current_exe.as_deref(), home.as_deref())
        else {
            self.toast
                .set(Some((chrome.manual_relaunch_copy().into(), false)));
            return;
        };
        self.update.update(|st| {
            st.pending_auto_restart = false;
            st.deferred_when_idle = false;
            st.idle_since = None;
            st.pending_relaunch_bundle = Some(bundle);
        });
        self.request_quit();
    }

    pub(crate) fn clear_pending_relaunch(self) {
        self.update.update(|st| st.pending_relaunch_bundle = None);
    }

    pub(crate) fn relaunch_if_requested(self) {
        let mut bundle = None;
        self.update.update(|st| {
            bundle = st.pending_relaunch_bundle.take();
        });
        if let Some(path) = bundle
            && let Err(err) = relaunch_app_bundle(&path)
        {
            let app = crate::platform_chrome::PlatformChrome::current().app_label;
            self.toast
                .set(Some((format!("Failed to relaunch {app}: {err:#}"), false)));
        }
    }
}
