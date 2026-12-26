//! Append-only NDJSON event stream backing `/mnt/package/events`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use alan_ap::Offset;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::root_bindings::RootBindingMode;

/// Event discriminator emitted on `/mnt/package/events`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageEventKind {
    /// A new package revision was installed into the catalog.
    Installed,
    /// An installed package was upgraded to a new revision.
    Upgraded,
    /// A package was removed from the catalog.
    Uninstalled,
    /// A package entered `retiring` state awaiting active lease release.
    Retiring,
    /// A package's Root binding changed (`catalog`, `manuals`, or `active`).
    BindingChanged,
    /// A supervised service owned by a package changed runtime status.
    ServiceStatusChanged,
    /// A newly added third-party Tap requires explicit human TOFU fingerprint approval.
    TapTofuRequired,
    /// A signed Tap successfully synchronized verified TUF metadata.
    TapSynced,
    /// A third-party Tap was removed.
    TapRemoved,
    /// A remote package was staged and awaits human review/approval.
    StagedForReview,
    /// A staged install or held upgrade was rejected and discarded.
    StagedRejected,
    /// An upgrade expanded capabilities and is held pending explicit human re-approval.
    PermissionDiffRequired,
}

/// One NDJSON event line emitted on `/mnt/package/events`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageEvent {
    /// Monotonic per-service sequence number starting at 1.
    pub seq: u64,
    /// UTC timestamp when the event was recorded.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Event kind discriminator.
    pub event: PackageEventKind,
    /// Affected canonical package identifier (or tap alias for tap-level events).
    pub package_id: String,
    /// Affected content revision digest, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Resulting Root binding mode for binding transitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_mode: Option<RootBindingMode>,
    /// Affected staged review identifier for review/held-upgrade events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_id: Option<String>,
    /// Affected Tap alias for remote/tap events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Concise human-readable detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

struct EventStreamInner {
    bytes: Mutex<Vec<u8>>,
    length: watch::Sender<u64>,
    next_seq: AtomicU64,
}

/// Offset-readable append-only NDJSON stream for `/mnt/package/events`.
#[derive(Clone)]
pub(super) struct PackageEventStream {
    inner: Arc<EventStreamInner>,
}

impl PackageEventStream {
    pub(super) fn new() -> Self {
        let (length, _) = watch::channel(0);
        Self {
            inner: Arc::new(EventStreamInner {
                bytes: Mutex::new(Vec::new()),
                length,
                next_seq: AtomicU64::new(1),
            }),
        }
    }

    pub(super) fn emit(
        &self,
        event: PackageEventKind,
        package_id: impl Into<String>,
        revision: Option<String>,
        binding_mode: Option<RootBindingMode>,
        detail: Option<String>,
    ) {
        self.emit_detailed(
            event,
            package_id,
            revision,
            binding_mode,
            None,
            None,
            detail,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal structured event builder"
    )]
    pub(super) fn emit_detailed(
        &self,
        event: PackageEventKind,
        package_id: impl Into<String>,
        revision: Option<String>,
        binding_mode: Option<RootBindingMode>,
        staged_id: Option<String>,
        tap: Option<String>,
        detail: Option<String>,
    ) {
        let seq = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
        let record = PackageEvent {
            seq,
            timestamp: chrono::Utc::now(),
            event,
            package_id: package_id.into(),
            revision,
            binding_mode,
            staged_id,
            tap,
            detail,
        };
        let Ok(mut encoded) = serde_json::to_vec(&record) else {
            return;
        };
        encoded.push(b'\n');
        let length = {
            let mut retained = self.inner.bytes.lock().unwrap_or_else(|e| e.into_inner());
            retained.extend_from_slice(&encoded);
            retained.len() as u64
        };
        let _ = self.inner.length.send(length);
    }

    pub(super) fn len(&self) -> u64 {
        self.inner
            .bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len() as u64
    }

    /// Reads bytes starting at `offset`, waiting asynchronously when `offset >= current_len`
    /// without holding any mutex across `.await`.
    pub(super) async fn read(&self, offset: Offset, count: u32) -> Vec<u8> {
        if count == 0 {
            return Vec::new();
        }
        let mut changes = self.inner.length.subscribe();
        loop {
            {
                let retained = self.inner.bytes.lock().unwrap_or_else(|e| e.into_inner());
                let start = offset as usize;
                if start < retained.len() {
                    let end = retained.len().min(start.saturating_add(count as usize));
                    return retained[start..end].to_vec();
                }
            }
            if changes.changed().await.is_err() {
                return Vec::new();
            }
        }
    }
}
