//! Remote access state, Host Command Plane CLI bridge, and local `aP` remote proxy runner.
//!
//! Keeps `apps/alan-gui` strictly dependency-light (linking only `alan-ap`, `alan-shell`,
//! and `alan-agent-protocol`) with zero private database and zero non-`aP` semantic APIs:
//! - Host Reachability status, live toggle, QR pairing tokens, paired peers, and peer
//!   revocation delegate to the bundled `alan remote ...` Host Command Plane commands.
//! - Remote Host Attachment spawns `alan remote proxy <peer> [--lease <id>]`, which carries
//!   raw `aP` over Iroh QUIC onto a private same-UID local Unix socket consumed by `client.rs`.

use anyhow::Result;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use crate::discovery::Candidate;
use crate::host_runner::ManagedHost;
use crate::state::{Instance, Link, Store, spawn_detached};
use crate::worker::Intent;

mod proxy;
use proxy::shutdown_proxies;
pub(crate) use proxy::spawn_stderr_drain;
pub use proxy::{
    ParsedRemoteReady, RemoteProxy, fetch_remote_peers_sync, fetch_remote_status_sync,
    issue_pairing_token_sync, join_remote_peer_sync, parse_proxy_error_line,
    parse_proxy_ready_line, revoke_remote_peer_sync, set_remote_reachability_sync,
};

/// Mirror of `alan_os_host::remote_iroh::SleepAssertionStatus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// Live Remote Reachability status returned by `alan remote status|enable|disable --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemoteStatusReport {
    #[serde(default)]
    pub host_running: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub sleep_assertion: SleepGuardState,
    #[serde(default)]
    pub connected_peers: Vec<String>,
    #[serde(default)]
    pub active_lease_count: usize,
    #[serde(default)]
    pub paired_peer_count: usize,
}

/// Redacted mutually paired peer from `alan remote peers --json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PairedPeerDto {
    pub peer_id: String,
    pub device_label: String,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
    #[serde(default)]
    pub paired_at: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub role: String,
}

impl PairedPeerDto {
    pub fn short_id(&self) -> String {
        short_node_id(&self.peer_id)
    }

    pub fn role_label(&self) -> &'static str {
        match self.role.as_str() {
            "owner_mobile" => "Owner Mobile",
            "owner_companion" => "Owner Companion",
            _ => "Paired Device",
        }
    }
}

/// Response from `alan remote peers --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemotePeersReport {
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub peers: Vec<PairedPeerDto>,
}

/// Short-lived single-use pairing token & vector QR path from `alan remote pair --json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PairingTokenDto {
    pub token: String,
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
        format!("alan remote pair --join \"{}\"", self.token)
    }
}

/// Live revocation receipt from `alan remote revoke <peer> --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RemoteRevokeReport {
    #[serde(default)]
    pub live_revocation: Option<LiveRevocationCounts>,
    #[serde(default)]
    pub live_host_warning: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LiveRevocationCounts {
    #[serde(default)]
    pub revoked_leases: Vec<String>,
    #[serde(default)]
    pub terminated_pids: Vec<u64>,
}

/// Truthful lifecycle state of a client-side Remote Host Attachment in `Alan.app`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteAttachPhase {
    Connecting,
    Attached {
        boot_id: String,
        lease_id: String,
        entry_pid: u64,
        transport_path: String,
    },
    Reconnecting {
        boot_id: Option<String>,
        lease_id: String,
    },
    Offline {
        boot_id: Option<String>,
        lease_id: Option<String>,
        reason: String,
    },
}

/// Tracked client-side Remote Host Attachment for one paired peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAttachmentEntry {
    pub peer_id: String,
    pub device_label: String,
    pub phase: RemoteAttachPhase,
}

impl RemoteAttachmentEntry {
    pub fn boot_id(&self) -> Option<&str> {
        match &self.phase {
            RemoteAttachPhase::Connecting => None,
            RemoteAttachPhase::Attached { boot_id, .. } => Some(boot_id.as_str()),
            RemoteAttachPhase::Reconnecting { boot_id, .. }
            | RemoteAttachPhase::Offline { boot_id, .. } => boot_id.as_deref(),
        }
    }

    pub fn lease_id(&self) -> Option<&str> {
        match &self.phase {
            RemoteAttachPhase::Connecting => None,
            RemoteAttachPhase::Attached { lease_id, .. }
            | RemoteAttachPhase::Reconnecting { lease_id, .. } => Some(lease_id.as_str()),
            RemoteAttachPhase::Offline { lease_id, .. } => lease_id.as_deref(),
        }
    }

    pub fn status_label(&self) -> &'static str {
        match &self.phase {
            RemoteAttachPhase::Connecting => "Connecting…",
            RemoteAttachPhase::Attached { .. } => "Attached",
            RemoteAttachPhase::Reconnecting { .. } => "Reconnecting…",
            RemoteAttachPhase::Offline { .. } => "Offline",
        }
    }
}

/// UI-thread projection of Remote Reachability, pairing token, paired peers, and remote attachments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteState {
    pub status: RemoteStatusReport,
    pub peers: Vec<PairedPeerDto>,
    pub local_node_id: Option<String>,
    pub pairing: Option<PairingTokenDto>,
    pub join_token_draft: String,
    pub join_as_companion: bool,
    pub attachments: Vec<RemoteAttachmentEntry>,
    pub in_flight: usize,
    pub reachability_toggling: bool,
    pub(crate) status_epoch: u64,
    pub last_error: Option<String>,
}

impl RemoteState {
    pub fn is_busy(&self) -> bool {
        self.in_flight > 0 || self.reachability_toggling
    }

    pub fn begin_op(&mut self) {
        self.in_flight = self.in_flight.saturating_add(1);
    }

    pub fn finish_op(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    pub fn effective_node_id(&self) -> Option<&str> {
        self.status
            .node_id
            .as_deref()
            .or(self.local_node_id.as_deref())
    }

    pub fn paired_peer_count(&self) -> usize {
        if !self.peers.is_empty() {
            self.peers.len()
        } else {
            self.status.paired_peer_count
        }
    }

    pub fn is_peer_connected(&self, peer_id: &str) -> bool {
        self.status.connected_peers.iter().any(|id| id == peer_id)
    }

    pub fn attachment_for_peer(&self, peer_id: &str) -> Option<&RemoteAttachmentEntry> {
        self.attachments.iter().find(|a| a.peer_id == peer_id)
    }

    pub fn attachment_for_boot(&self, boot_id: &str) -> Option<&RemoteAttachmentEntry> {
        self.attachments
            .iter()
            .find(|a| a.boot_id() == Some(boot_id))
    }

    pub fn begin_reachability_toggle(&mut self) -> bool {
        if self.reachability_toggling {
            return false;
        }
        self.reachability_toggling = true;
        self.begin_op();
        self.status_epoch = self.status_epoch.wrapping_add(1);
        self.last_error = None;
        true
    }

    pub fn finish_reachability_toggle(&mut self) {
        if self.reachability_toggling {
            self.reachability_toggling = false;
            self.finish_op();
        }
    }

    pub fn apply_refresh_if_current(
        &mut self,
        epoch: u64,
        status: RemoteStatusReport,
        peers_report: RemotePeersReport,
    ) -> bool {
        if self.reachability_toggling || self.status_epoch != epoch {
            return false;
        }
        self.apply_status_and_peers(status, peers_report);
        true
    }

    pub fn apply_status_and_peers(
        &mut self,
        mut status: RemoteStatusReport,
        peers_report: RemotePeersReport,
    ) {
        status.paired_peer_count = peers_report.peers.len();
        if status.node_id.is_none() {
            status.node_id = peers_report.node_id.clone();
        }
        if !status.enabled {
            self.pairing = None;
        }
        self.status = status;
        self.local_node_id = peers_report.node_id;
        self.peers = peers_report.peers;
        self.last_error = None;
    }

    pub fn apply_reachability_toggled(&mut self, mut status: RemoteStatusReport) {
        if !self.peers.is_empty() {
            status.paired_peer_count = self.peers.len();
        }
        if !status.enabled {
            self.pairing = None;
        }
        if status.node_id.is_some() {
            self.local_node_id = status.node_id.clone();
        }
        self.status = status;
        self.last_error = None;
    }

    pub fn apply_pairing_token(&mut self, token: PairingTokenDto) {
        self.pairing = Some(token);
        self.last_error = None;
    }

    pub fn clear_pairing_token(&mut self) {
        self.pairing = None;
    }

    /// Remove a revoked peer from local UI state and return any attached remote `boot_id`
    /// that must also be detached locally.
    pub fn apply_peer_revoked(&mut self, selector: &str) -> Option<String> {
        let trimmed = selector.trim();
        let removed_id = self
            .peers
            .iter()
            .find(|p| p.peer_id == trimmed || p.device_label.eq_ignore_ascii_case(trimmed))
            .map(|p| p.peer_id.clone())
            .unwrap_or_else(|| trimmed.to_string());
        self.peers.retain(|p| p.peer_id != removed_id);
        self.status.paired_peer_count = self.peers.len();
        self.status.connected_peers.retain(|id| id != &removed_id);
        self.last_error = None;
        self.remove_attachment_for_peer(&removed_id)
    }

    /// Apply a `RemoteRevokeReport` to UI state, surfacing any `live_host_warning` visibly
    /// instead of reporting a clean live-termination success when the host could not be reached.
    /// Returns `(detached_boot_id, toast_message, is_confirmed_ok)`.
    pub fn apply_peer_revoked_report(
        &mut self,
        selector: &str,
        label: &str,
        report: &RemoteRevokeReport,
    ) -> (Option<String>, String, bool) {
        let detached_boot = self.apply_peer_revoked(selector);
        if let Some(live) = &report.live_revocation {
            let msg = format!(
                "Revoked {label} ({} lease(s), {} process(es) terminated)",
                live.revoked_leases.len(),
                live.terminated_pids.len()
            );
            (detached_boot, msg, true)
        } else if let Some(warning) = report
            .live_host_warning
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            let msg = format!(
                "Removed {label} from Host Store allowlist, but could not confirm immediate live session/process termination: {warning}"
            );
            self.last_error = Some(msg.clone());
            (detached_boot, msg, false)
        } else {
            let msg = format!("Revoked {label} from Host Store allowlist");
            (detached_boot, msg, true)
        }
    }

    pub fn begin_attach(&mut self, peer_id: &str, device_label: &str, lease_id: Option<String>) {
        let prior_boot = self
            .attachment_for_peer(peer_id)
            .and_then(|entry| entry.boot_id().map(ToString::to_string));
        let phase = match lease_id {
            Some(lease_id) => RemoteAttachPhase::Reconnecting {
                boot_id: prior_boot,
                lease_id,
            },
            None => RemoteAttachPhase::Connecting,
        };
        if let Some(existing) = self.attachments.iter_mut().find(|a| a.peer_id == peer_id) {
            existing.device_label = device_label.to_string();
            existing.phase = phase;
        } else {
            self.attachments.push(RemoteAttachmentEntry {
                peer_id: peer_id.to_string(),
                device_label: device_label.to_string(),
                phase,
            });
        }
        self.last_error = None;
    }

    pub fn apply_attach_ready(
        &mut self,
        peer_id: &str,
        device_label: &str,
        boot_id: String,
        lease_id: String,
        entry_pid: u64,
        transport_path: String,
    ) {
        let phase = RemoteAttachPhase::Attached {
            boot_id,
            lease_id,
            entry_pid,
            transport_path,
        };
        if let Some(existing) = self.attachments.iter_mut().find(|a| a.peer_id == peer_id) {
            existing.device_label = device_label.to_string();
            existing.phase = phase;
        } else {
            self.attachments.push(RemoteAttachmentEntry {
                peer_id: peer_id.to_string(),
                device_label: device_label.to_string(),
                phase,
            });
        }
        self.last_error = None;
    }

    /// Record an attachment failure truthfully: network/unreachable failures mark the peer
    /// `Offline`, while non-offline errors (revoked/unpaired/invalid lease/config error) avoid
    /// claiming the remote host is offline and surface the exact error banner instead.
    pub fn apply_attach_failure(
        &mut self,
        peer_id: &str,
        device_label: &str,
        offline: bool,
        reason: String,
    ) -> String {
        if offline {
            self.apply_attach_offline(peer_id, device_label, reason.clone());
            return format!("{device_label} is offline: {reason}");
        }
        self.last_error = Some(reason.clone());
        if let Some(pos) = self.attachments.iter().position(|a| a.peer_id == peer_id) {
            if let Some(boot_id) = self.attachments[pos].boot_id().map(ToString::to_string) {
                self.attachments[pos].device_label = device_label.to_string();
                self.attachments[pos].phase = RemoteAttachPhase::Offline {
                    boot_id: Some(boot_id),
                    lease_id: None,
                    reason: reason.clone(),
                };
            } else {
                self.attachments.remove(pos);
            }
        }
        format!("Could not attach to {device_label}: {reason}")
    }

    pub fn apply_attach_offline(&mut self, peer_id: &str, device_label: &str, reason: String) {
        if let Some(existing) = self.attachments.iter_mut().find(|a| a.peer_id == peer_id) {
            let boot_id = existing.boot_id().map(ToString::to_string);
            let lease_id = existing.lease_id().map(ToString::to_string);
            existing.device_label = device_label.to_string();
            existing.phase = RemoteAttachPhase::Offline {
                boot_id,
                lease_id,
                reason,
            };
        } else {
            self.attachments.push(RemoteAttachmentEntry {
                peer_id: peer_id.to_string(),
                device_label: device_label.to_string(),
                phase: RemoteAttachPhase::Offline {
                    boot_id: None,
                    lease_id: None,
                    reason,
                },
            });
        }
    }

    /// Transition an attached remote peer to truthful `Offline` when its `aP` link drops,
    /// retaining `boot_id` and `lease_id` so the user can reattach without re-driving execution.
    pub fn apply_boot_lost(&mut self, boot_id: &str, reason: String) -> bool {
        let Some(existing) = self
            .attachments
            .iter_mut()
            .find(|a| a.boot_id() == Some(boot_id))
        else {
            return false;
        };
        let lease_id = existing.lease_id().map(ToString::to_string);
        existing.phase = RemoteAttachPhase::Offline {
            boot_id: Some(boot_id.to_string()),
            lease_id,
            reason,
        };
        true
    }

    pub fn remove_attachment_for_peer(&mut self, peer_id: &str) -> Option<String> {
        let pos = self.attachments.iter().position(|a| a.peer_id == peer_id)?;
        let entry = self.attachments.remove(pos);
        entry.boot_id().map(ToString::to_string)
    }

    pub fn remove_attachment_for_boot(&mut self, boot_id: &str) {
        self.attachments.retain(|a| a.boot_id() != Some(boot_id));
    }
}

pub fn short_node_id(node_id: &str) -> String {
    let trimmed = node_id.trim();
    if trimmed.chars().count() <= 16 {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(12).collect();
        format!("{prefix}…")
    }
}

impl Store {
    pub fn remote_attachment_for_boot(&self, boot_id: &str) -> Option<RemoteAttachmentEntry> {
        self.remote
            .with(|r| r.attachment_for_boot(boot_id).cloned())
    }

    fn report_remote_error(&self, msg: String) {
        self.remote.update(|r| r.last_error = Some(msg.clone()));
        self.toast.set(Some((msg, false)));
    }

    pub fn refresh_remote(&self) {
        let store = *self;
        let epoch = store.remote.with_untracked(|r| r.status_epoch);
        store.remote.update(RemoteState::begin_op);
        spawn_detached(async move {
            let res = blocking(|| {
                let status = fetch_remote_status_sync()?;
                let peers = fetch_remote_peers_sync()?;
                Ok::<_, anyhow::Error>((status, peers))
            })
            .await
            .map_err(|err| format!("{err}"))
            .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if untracked(|| store.remote.try_get()).is_none() {
                return;
            }
            store.remote.update(RemoteState::finish_op);
            match res {
                Ok((status, peers)) => {
                    store.remote.update(|r| {
                        let _ = r.apply_refresh_if_current(epoch, status, peers);
                    });
                }
                Err(msg) => {
                    if !store
                        .remote
                        .with_untracked(|r| r.reachability_toggling || r.status_epoch != epoch)
                    {
                        store.remote.update(|r| r.last_error = Some(msg));
                    }
                }
            }
        });
    }

    pub fn toggle_remote_reachability(&self, enabled: bool) {
        if self.quitting.get_untracked() {
            return;
        }
        if enabled
            && self.workstation.with_untracked(|w| {
                w.placement == crate::workstation::WorkstationPlacement::LocalVm
            })
        {
            self.report_remote_error(
                "Remote Reachability cannot spawn a Local Host-Native host while Local VM Workstation placement is active. Switch placement to Local Host-Native in Settings → Workstation to enable host reachability."
                    .into(),
            );
            return;
        }
        let mut started = false;
        self.remote.update(|r| {
            started = r.begin_reachability_toggle();
        });
        if !started {
            return;
        }
        let store = *self;
        let posture = self.default_posture.get_untracked();
        spawn_detached(async move {
            let res = blocking(
                move || -> Result<(Option<ManagedHost>, RemoteStatusReport, RemotePeersReport)> {
                    let mut owned_host = None;
                    let status = if enabled && crate::discovery::inspect_canonical().is_err() {
                        match ManagedHost::spawn_canonical_remote(posture, true) {
                            Ok(host) => match fetch_remote_status_sync() {
                                Ok(status) => {
                                    owned_host = Some(host);
                                    status
                                }
                                Err(err) => {
                                    crate::host_runner::shutdown_all(Vec::new(), Some(host));
                                    return Err(err);
                                }
                            },
                            Err(spawn_err) => {
                                if crate::discovery::inspect_canonical().is_ok() {
                                    set_remote_reachability_sync(true)?
                                } else {
                                    return Err(spawn_err);
                                }
                            }
                        }
                    } else if !enabled && crate::discovery::inspect_canonical().is_err() {
                        fetch_remote_status_sync()?
                    } else {
                        set_remote_reachability_sync(enabled)?
                    };
                    let peers = fetch_remote_peers_sync().unwrap_or_default();
                    Ok((owned_host, status, peers))
                },
            )
            .await
            .map_err(|err| format!("{err}"))
            .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if store.quitting.try_get().unwrap_or(true) {
                if let Ok((Some(host), _, _)) = res {
                    store.drain_resources(Vec::new(), Some(host));
                }
                if untracked(|| store.remote.try_get()).is_some() {
                    store.remote.update(RemoteState::finish_reachability_toggle);
                }
                return;
            }
            store.remote.update(RemoteState::finish_reachability_toggle);
            match res {
                Ok((owned_host, status, peers)) => {
                    if let Some(host) = owned_host {
                        store.attach_canonical_owned(host, false);
                    }
                    let active = status.enabled;
                    store
                        .remote
                        .update(|r| r.apply_status_and_peers(status, peers));
                    store.toast.set(Some((
                        if active {
                            "Remote Reachability enabled".into()
                        } else {
                            "Remote Reachability disabled".into()
                        },
                        true,
                    )));
                }
                Err(msg) => store.report_remote_error(msg),
            }
        });
    }

    pub fn generate_remote_pairing_token(&self) {
        let store = *self;
        store.remote.update(|r| {
            r.begin_op();
            r.last_error = None;
        });
        spawn_detached(async move {
            let res = blocking(issue_pairing_token_sync)
                .await
                .map_err(|err| format!("{err}"))
                .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if untracked(|| store.remote.try_get()).is_none() {
                return;
            }
            store.remote.update(RemoteState::finish_op);
            match res {
                Ok(token) => {
                    store.remote.update(|r| r.apply_pairing_token(token));
                    store.toast.set(Some((
                        "Generated single-use pairing QR & token".into(),
                        true,
                    )));
                }
                Err(msg) => store.report_remote_error(msg),
            }
        });
    }

    pub fn clear_remote_pairing_token(&self) {
        self.remote.update(RemoteState::clear_pairing_token);
    }

    pub fn join_remote_peer(&self, token: String) {
        let trimmed = token.trim().to_string();
        if trimmed.is_empty() {
            self.toast.set(Some((
                "Paste an `alan-pair-v1:...` token first".into(),
                false,
            )));
            return;
        }
        let store = *self;
        store.remote.update(|r| {
            r.begin_op();
            r.last_error = None;
        });
        let as_companion = self.remote.with_untracked(|r| r.join_as_companion);
        spawn_detached(async move {
            let res = blocking(move || join_remote_peer_sync(&trimmed, None, as_companion))
                .await
                .map_err(|err| format!("{err}"))
                .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if untracked(|| store.remote.try_get()).is_none() {
                return;
            }
            store.remote.update(RemoteState::finish_op);
            match res {
                Ok(peer) => {
                    let name = peer.device_label;
                    store.remote.update(|r| r.join_token_draft.clear());
                    store.refresh_remote();
                    store.toast.set(Some((format!("Paired with {name}"), true)));
                }
                Err(msg) => store.report_remote_error(msg),
            }
        });
    }

    pub fn revoke_remote_peer(&self, peer_id: String, label: String) {
        let store = *self;
        store.remote.update(|r| {
            r.begin_op();
            r.last_error = None;
        });
        spawn_detached(async move {
            let pid = peer_id.clone();
            let res = blocking(move || revoke_remote_peer_sync(&pid))
                .await
                .map_err(|err| format!("{err}"))
                .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if untracked(|| store.remote.try_get()).is_none() {
                return;
            }
            store.remote.update(RemoteState::finish_op);
            match res {
                Ok(report) => {
                    let mut outcome = (None, String::new(), true);
                    store.remote.update(|r| {
                        outcome = r.apply_peer_revoked_report(&peer_id, &label, &report);
                    });
                    let (detached_boot, summary, confirmed_ok) = outcome;
                    if let Some(boot_id) = detached_boot {
                        store.detach(&boot_id);
                    }
                    store.toast.set(Some((summary, confirmed_ok)));
                    if confirmed_ok {
                        store.refresh_remote();
                    }
                }
                Err(msg) => store.report_remote_error(msg),
            }
        });
    }

    pub fn attach_remote_peer(
        &self,
        peer_id: String,
        device_label: String,
        lease_id: Option<String>,
    ) {
        if self.quitting.get_untracked() {
            return;
        }
        let (in_flight, prior_boot_id) = self.remote.with_untracked(|r| {
            let entry = r.attachment_for_peer(&peer_id);
            let in_flight = entry.is_some_and(|a| {
                matches!(
                    a.phase,
                    RemoteAttachPhase::Connecting | RemoteAttachPhase::Reconnecting { .. }
                )
            });
            let prior = entry.and_then(|a| a.boot_id().map(ToString::to_string));
            (in_flight, prior)
        });
        if in_flight {
            return;
        }
        let store = *self;
        let is_reconnect = lease_id.is_some();
        store
            .remote
            .update(|r| r.begin_attach(&peer_id, &device_label, lease_id.clone()));
        store.toast.set(Some((
            if is_reconnect {
                format!("Reconnecting to {device_label}…")
            } else {
                format!("Attaching to remote host {device_label}…")
            },
            true,
        )));

        spawn_detached(async move {
            let pid = peer_id.clone();
            let lease = lease_id.clone();
            let spawned = blocking(move || RemoteProxy::spawn(&pid, lease.as_deref())).await;
            let cancelled = store.quitting.get_untracked()
                || store
                    .remote
                    .with_untracked(|r| r.attachment_for_peer(&peer_id).is_none());
            if cancelled {
                if let Ok(Ok(proxy)) = spawned {
                    store.drain_remote_proxies(vec![proxy]);
                }
                return;
            }
            match spawned {
                Ok(Ok(proxy)) => {
                    let ready = proxy.ready.clone();
                    let boot_id = ready.candidate.status.boot_id.clone();
                    if let Some(old_boot) = prior_boot_id.as_deref()
                        && old_boot != boot_id
                    {
                        store.detach(old_boot);
                    }
                    let prev = store
                        .remote_proxies
                        .with(|map| map.insert(boot_id.clone(), proxy));
                    if let Some(old_proxy) = prev {
                        store.drain_remote_proxies(vec![old_proxy]);
                    }
                    store.remote.update(|r| {
                        r.apply_attach_ready(
                            &ready.peer_id,
                            &ready.device_label,
                            boot_id.clone(),
                            ready.lease_id.clone(),
                            ready.entry_pid,
                            ready.transport_path.clone(),
                        );
                    });
                    store.attach_remote_candidate(
                        ready.candidate,
                        ready.device_label.clone(),
                        ready.transport_path.clone(),
                    );
                    store.toast.set(Some((
                        format!(
                            "Attached to {} via {} (lease {})",
                            ready.device_label, ready.transport_path, ready.lease_id
                        ),
                        true,
                    )));
                }
                Ok(Err(err)) => {
                    let mut toast = String::new();
                    store.remote.update(|r| {
                        toast = r.apply_attach_failure(
                            &peer_id,
                            &device_label,
                            err.offline,
                            err.reason,
                        );
                    });
                    store.toast.set(Some((toast, false)));
                }
                Err(err) => {
                    let mut toast = String::new();
                    store.remote.update(|r| {
                        toast = r.apply_attach_failure(
                            &peer_id,
                            &device_label,
                            false,
                            format!("{err}"),
                        );
                    });
                    store.toast.set(Some((toast, false)));
                }
            }
        });
    }

    fn attach_remote_candidate(
        &self,
        candidate: Candidate,
        device_label: String,
        transport_path: String,
    ) {
        let key = candidate.status.boot_id.clone();
        let display_name = format!("{device_label} (remote)");
        let posture = format!("remote · {transport_path}");
        let mut attach_epoch = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                existing.candidate = candidate.clone();
                existing.project_name = Some(display_name);
                existing.posture = posture;
                attach_epoch = Some(existing.begin_reattach());
            } else {
                list.push(Instance {
                    candidate: candidate.clone(),
                    agent: None,
                    focus_epoch: 0,
                    link: Link::Attaching,
                    snap: crate::client::Snapshot::default(),
                    live: String::new(),
                    output_watermark: 0,
                    writes: Vec::new(),
                    managed: false,
                    ephemeral: false,
                    project_name: Some(display_name),
                    project_dir: None,
                    posture,
                });
                attach_epoch = Some(0);
            }
        });
        if attach_epoch.is_some() {
            self.clear_live_for(&key, Some(0));
        }
        self.select_instance(&key);
        if let Some(epoch) = attach_epoch {
            self.send(Intent::Attach { candidate, epoch });
        }
    }

    pub(crate) fn reattach_remote_if_known(&self, boot_id: &str) -> bool {
        let entry = self.remote.with_untracked(|r| {
            r.attachment_for_boot(boot_id).map(|a| {
                (
                    a.peer_id.clone(),
                    a.device_label.clone(),
                    a.lease_id().map(ToString::to_string),
                )
            })
        });
        let Some((peer_id, device_label, lease_id)) = entry else {
            return false;
        };
        self.attach_remote_peer(peer_id, device_label, lease_id);
        true
    }

    pub fn disconnect_remote_peer(&self, peer_id: &str) {
        let mut removed_boot = None;
        self.remote.update(|r| {
            removed_boot = r.remove_attachment_for_peer(peer_id);
        });
        if let Some(boot_id) = removed_boot {
            self.detach(&boot_id);
        }
    }

    pub(crate) fn drain_remote_proxies(&self, proxies: Vec<RemoteProxy>) {
        if proxies.is_empty() {
            return;
        }
        let store = *self;
        self.stopping.update(|count| *count += 1);
        spawn_detached(async move {
            let _ = blocking(move || shutdown_proxies(proxies)).await;
            if untracked(|| store.stopping.try_get()).is_none() {
                return;
            }
            store
                .stopping
                .update(|count| *count = count.saturating_sub(1));
            if store.quitting.get_untracked() {
                store.try_finalize_quit_snapshot();
            }
            store.finish_shutdown();
        });
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
