//! Software update state machine and CLI bridge for `Alan.app`.
//!
//! Delegates manifest verification, SHA-256 checks, channel persistence, and
//! atomic CLI + `Alan.app` installation to `alan update` so the GUI never
//! duplicates release logic.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use nsh_core::prelude::*;
use serde::Deserialize;

use crate::cli_bridge::run_alan_sync;
use crate::state::Store;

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
    pub channel: ReleaseChannel,
    pub current_version: String,
    pub check_seq: u64,
    pub channel_seq: u64,
    pub channel_switching: bool,
    pub pending_channel: Option<ReleaseChannel>,
    pub checking: bool,
    pub applying: bool,
    pub notice: Option<UpdateNotice>,
    pub applied_version: Option<String>,
    pub applied_app_path: Option<PathBuf>,
    pub pending_relaunch_bundle: Option<PathBuf>,
    pub last_error: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            channel: ReleaseChannel::Stable,
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            check_seq: 0,
            channel_seq: 0,
            channel_switching: false,
            pending_channel: None,
            checking: false,
            applying: false,
            notice: None,
            applied_version: None,
            applied_app_path: None,
            pending_relaunch_bundle: None,
            last_error: None,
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
                    self.notice = Some(UpdateNotice {
                        latest_version: report.target_version.clone(),
                        channel: ch,
                        release_url: report.release_url.clone(),
                    });
                    Some((
                        format!(
                            "Update available: v{} ({}) — install from Settings",
                            report.target_version,
                            ch.as_str()
                        ),
                        true,
                    ))
                } else {
                    self.notice = None;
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
        match outcome {
            Ok(report) => {
                if let Some(ch) = ReleaseChannel::parse(&report.channel) {
                    self.channel = ch;
                }
                if let Some(cur) = report.effective_current_version() {
                    self.current_version = cur.to_owned();
                }
                self.notice = None;
                self.last_error = None;
                if report.was_updated() {
                    let target = if report.target_version.trim().is_empty() {
                        self.current_version.clone()
                    } else {
                        report.target_version.clone()
                    };
                    self.applied_version = Some(target.clone());
                    self.applied_app_path = report.app_path.map(PathBuf::from);
                    (
                        format!(
                            "Installed Alan v{} ({}) — click Restart to apply",
                            target,
                            self.channel.as_str()
                        ),
                        true,
                    )
                } else {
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
                self.last_error = Some(err.clone());
                (format!("Update install failed: {err}"), false)
            }
        }
    }

    pub fn subtitle(&self) -> String {
        if let Some(ver) = &self.applied_version {
            format!("v{ver} installed — restart Alan.app to apply")
        } else if self.applying {
            format!(
                "Downloading and verifying {} update…",
                self.channel.as_str()
            )
        } else if self.checking {
            format!("Checking {} channel for updates…", self.channel.as_str())
        } else if let Some(n) = &self.notice {
            format!(
                "v{} · v{} available on {} channel",
                self.current_version,
                n.latest_version,
                n.channel.as_str()
            )
        } else if let Some(err) = &self.last_error {
            format!("v{} · last check failed: {err}", self.current_version)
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

pub fn apply_update_sync(channel: ReleaseChannel) -> Result<UpdateReport> {
    let out = run_alan_sync(&["update", "--channel", channel.as_str(), "--json"])?;
    serde_json::from_str(&out).context("decode `alan update --json`")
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
    #[cfg(not(target_os = "macos"))]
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
        let (applying, checking, channel) = self
            .update
            .with_untracked(|st| (st.applying, st.checking, st.channel));
        if applying {
            return;
        }
        if checking {
            self.toast
                .set(Some(("Checking for updates, please wait…".into(), true)));
            return;
        }
        self.update.update(|st| {
            st.check_seq = st.check_seq.wrapping_add(1);
            st.applying = true;
            st.last_error = None;
        });
        self.toast.set(Some((
            format!(
                "Downloading and verifying Alan {} update…",
                channel.as_str()
            ),
            true,
        )));
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || apply_update_sync(channel)).await;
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
        let reported = self.update.with_untracked(|st| st.applied_app_path.clone());
        let current_exe = std::env::current_exe().ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(bundle) =
            resolve_target_app_bundle(reported.as_deref(), current_exe.as_deref(), home.as_deref())
        else {
            self.toast.set(Some((
                "Alan.app bundle not found — please relaunch manually.".into(),
                false,
            )));
            return;
        };
        self.update
            .update(|st| st.pending_relaunch_bundle = Some(bundle));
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
            self.toast.set(Some((
                format!("Failed to relaunch Alan.app: {err:#}"),
                false,
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report(channel: &str, current: &str, target: &str, avail: bool) -> UpdateReport {
        UpdateReport {
            channel: channel.into(),
            current_version: current.into(),
            target_version: target.into(),
            update_available: avail,
            updated: false,
            app_current_version: Some(current.into()),
            app_update_available: avail,
            app_updated: false,
            app_path: Some("/Applications/Alan.app".into()),
            release_url: Some(
                "https://github.com/thinksmart-systems/alan/releases/tag/beta".into(),
            ),
        }
    }

    #[test]
    fn check_outcome_ignores_stale_sequence_and_channel_mismatch() {
        let mut st = UpdateState {
            channel: ReleaseChannel::Beta,
            check_seq: 2,
            checking: true,
            ..Default::default()
        };
        // Stale sequence 1 is ignored.
        let stale = sample_report("stable", "0.1.12", "0.1.13", true);
        assert!(
            st.apply_check_outcome(1, ReleaseChannel::Stable, true, Ok(stale))
                .is_none()
        );
        assert!(st.checking);
        assert!(st.notice.is_none());

        // Matching sequence + channel records notice.
        let fresh = sample_report("beta", "0.1.13-beta.1", "0.1.13-beta.2", true);
        let toast = st.apply_check_outcome(2, ReleaseChannel::Beta, false, Ok(fresh));
        assert!(toast.is_some());
        assert!(!st.checking);
        assert_eq!(st.current_version, "0.1.13-beta.1");
        assert_eq!(
            st.notice.as_ref().map(|n| n.latest_version.as_str()),
            Some("0.1.13-beta.2")
        );
    }

    #[test]
    fn install_outcome_sets_applied_version_and_clears_notice() {
        let mut st = UpdateState {
            channel: ReleaseChannel::Beta,
            applying: true,
            notice: Some(UpdateNotice {
                latest_version: "0.1.13-beta.2".into(),
                channel: ReleaseChannel::Beta,
                release_url: None,
            }),
            ..Default::default()
        };
        let mut rep = sample_report("beta", "0.1.13-beta.1", "0.1.13-beta.2", true);
        rep.updated = true;
        rep.app_updated = true;
        let (msg, ok) = st.apply_install_outcome(Ok(rep));
        assert!(ok);
        assert!(msg.contains("0.1.13-beta.2"));
        assert!(!st.applying);
        assert!(st.notice.is_none());
        assert_eq!(st.applied_version.as_deref(), Some("0.1.13-beta.2"));
        assert_eq!(
            st.applied_app_path.as_deref(),
            Some(Path::new("/Applications/Alan.app"))
        );
    }

    #[test]
    fn resolve_target_app_bundle_prefers_reported_then_exe_ancestor() {
        let root =
            std::env::temp_dir().join(format!("alan-gui-update-test-{}", std::process::id()));
        let app = root.join("Alan.app");
        let exe = app.join("Contents/MacOS/alan-gui");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(
            resolve_target_app_bundle(Some(&app), None, None),
            Some(app.clone())
        );
        assert_eq!(resolve_target_app_bundle(None, Some(&exe), None), Some(app));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn channel_switches_serialize_and_discard_stale_completions() {
        let mut st = UpdateState::default();
        assert_eq!(
            st.request_channel_switch(ReleaseChannel::Beta),
            Some((1, ReleaseChannel::Beta))
        );
        // Rapid second switch while Beta persistence is in flight queues Stable instead of racing.
        assert_eq!(st.request_channel_switch(ReleaseChannel::Stable), None);
        assert_eq!(st.channel, ReleaseChannel::Stable);
        assert_eq!(st.pending_channel, Some(ReleaseChannel::Stable));

        // When Beta persistence finishes, it must NOT overwrite channel to Beta; it returns Stable next.
        let beta_rep = ChannelReport {
            channel: "beta".into(),
            binary_version: Some("0.1.13-beta.1".into()),
            switch_pending: false,
        };
        assert_eq!(
            st.finish_channel_switch(1, Ok(beta_rep)),
            Ok(Some((2, ReleaseChannel::Stable)))
        );
        assert_eq!(st.channel, ReleaseChannel::Stable);
        assert!(st.channel_switching);

        // When Stable persistence completes, switching finishes cleanly on Stable.
        let stable_rep = ChannelReport {
            channel: "stable".into(),
            binary_version: Some("0.1.12".into()),
            switch_pending: false,
        };
        assert_eq!(st.finish_channel_switch(2, Ok(stable_rep)), Ok(None));
        assert_eq!(st.channel, ReleaseChannel::Stable);
        assert!(!st.channel_switching);
    }
}
