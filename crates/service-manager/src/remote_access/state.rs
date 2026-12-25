//! Internal mutable state structures and terminal-entry pruning for [`super::RemoteAccessService`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use alan_kernel::{LiveNamespace, Pid};
use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;

use super::agent_guard::SubmittedWorkSet;
use super::reverse_export;
use super::types::{
    PeerRole, RemoteHandoffReceipt, RemoteLeaseMetadata, RemoteLeaseStatus, RemotePeerProvenance,
    RemoteTransportRevocationHook,
};

pub(crate) const MAX_PENDING_BOOTSTRAPS_PER_PEER: usize = 16;
pub(crate) const MAX_RETAINED_TERMINAL_ENTRIES: usize = 64;
pub(crate) const TERMINAL_ENTRY_RETENTION: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BootstrapPhase {
    Pending,
    Preparing,
    Ready(RemoteHandoffReceipt),
    Consumed,
    Cancelled,
    Failed(String),
}

impl BootstrapPhase {
    pub(crate) fn status_label(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Preparing => "preparing",
            Self::Ready(_) => "ready",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
        }
    }

    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self, Self::Consumed | Self::Cancelled | Self::Failed(_))
    }
}

pub(crate) struct BootstrapEntry {
    pub(crate) peer: RemotePeerProvenance,
    pub(crate) admission_gen: u64,
    pub(crate) phase: BootstrapPhase,
    pub(crate) phase_tx: watch::Sender<BootstrapPhase>,
    pub(crate) lease_id: Option<String>,
    pub(crate) entry_pid: Option<Pid>,
    pub(crate) terminal_at: Option<Instant>,
}

impl BootstrapEntry {
    pub(crate) fn set_phase(&mut self, next: BootstrapPhase) {
        if next.is_terminal() && self.terminal_at.is_none() {
            self.terminal_at = Some(Instant::now());
        }
        self.phase = next.clone();
        let _ = self.phase_tx.send_replace(next);
    }
}

pub(crate) struct LeaseEntry {
    pub(crate) lease_id: String,
    pub(crate) entry_pid: Pid,
    pub(crate) peer_id: String,
    pub(crate) device_label: String,
    pub(crate) transport_path: String,
    pub(crate) role: PeerRole,
    pub(crate) status: RemoteLeaseStatus,
    pub(crate) ttl: Duration,
    pub(crate) expires_at_instant: Instant,
    pub(crate) expires_at_utc: DateTime<Utc>,
    pub(crate) terminal_at: Option<Instant>,
    pub(crate) namespace: LiveNamespace,
    pub(crate) submitted_work: SubmittedWorkSet,
    pub(crate) commit_gate: Arc<Mutex<()>>,
    pub(crate) attachment_gen: u64,
    pub(crate) revoked_tx: watch::Sender<bool>,
    pub(crate) reverse_exports: BTreeMap<String, reverse_export::ActiveReverseExport>,
    pub(crate) companion_cancels: BTreeMap<u64, watch::Sender<bool>>,
}

impl LeaseEntry {
    pub(crate) fn metadata(&self) -> RemoteLeaseMetadata {
        RemoteLeaseMetadata {
            lease_id: self.lease_id.clone(),
            entry_pid: self.entry_pid.as_u64(),
            peer_id: self.peer_id.clone(),
            device_label: self.device_label.clone(),
            transport_path: self.transport_path.clone(),
            role: self.role,
            status: self.status,
            expires_at: self.expires_at_utc.to_rfc3339(),
        }
    }

    pub(crate) fn is_expired_at(&self, now: Instant) -> bool {
        self.status.is_reattachable() && now >= self.expires_at_instant
    }
}

pub(crate) struct RemoteAccessState {
    pub(crate) service_pid: Option<Pid>,
    pub(crate) next_bootstrap_id: u64,
    pub(crate) next_lease_id: u64,
    pub(crate) next_reverse_export_gen: u64,
    pub(crate) bootstraps: BTreeMap<String, BootstrapEntry>,
    pub(crate) leases: BTreeMap<String, LeaseEntry>,
    pub(crate) revocation_hook: Option<Arc<dyn RemoteTransportRevocationHook>>,
}

/// Prune terminal bootstrap and lease entries whose retention window has elapsed,
/// and bound retained terminal counts to `max_retained` (evicting oldest first).
pub(crate) fn prune_terminal_entries(
    state: &mut RemoteAccessState,
    now: Instant,
    retention: Duration,
    max_retained: usize,
) {
    state.bootstraps.retain(|_, entry| {
        if !entry.phase.is_terminal() {
            return true;
        }
        entry
            .terminal_at
            .is_none_or(|t| now.saturating_duration_since(t) < retention)
    });
    let mut terminal_bootstraps: Vec<(Instant, String)> = state
        .bootstraps
        .iter()
        .filter(|(_, entry)| entry.phase.is_terminal())
        .map(|(id, entry)| (entry.terminal_at.unwrap_or(now), id.clone()))
        .collect();
    if terminal_bootstraps.len() > max_retained {
        terminal_bootstraps.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let excess = terminal_bootstraps.len() - max_retained;
        for (_, id) in terminal_bootstraps.into_iter().take(excess) {
            state.bootstraps.remove(&id);
        }
    }

    state.leases.retain(|_, lease| {
        if lease.status.is_reattachable() {
            return true;
        }
        lease
            .terminal_at
            .is_none_or(|t| now.saturating_duration_since(t) < retention)
    });
    let mut terminal_leases: Vec<(Instant, String)> = state
        .leases
        .iter()
        .filter(|(_, lease)| !lease.status.is_reattachable())
        .map(|(id, lease)| (lease.terminal_at.unwrap_or(now), id.clone()))
        .collect();
    if terminal_leases.len() > max_retained {
        terminal_leases.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let excess = terminal_leases.len() - max_retained;
        for (_, id) in terminal_leases.into_iter().take(excess) {
            state.leases.remove(&id);
        }
    }
}
