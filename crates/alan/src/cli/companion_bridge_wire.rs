//! Wire protocol, stdio helpers, and fail-closed native overlay display confirmation gate
//! for [`super::CompanionBridgeSession`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_ap::ErrorCode;
use alan_service_manager::companion_term::{
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermFs, CompanionTier, CompanionTransportKind,
};
use alan_service_manager::desktopfs::{DesktopBackendError, OverlayState};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Maximum time desktop actuation will wait for `Alan.app` to confirm that the native
/// click-through presence overlay window is visible on screen before failing closed.
pub(crate) const OVERLAY_ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// Inbound JSONL control command received on stdin from `Alan.app`.
#[allow(
    clippy::enum_variant_names,
    reason = "serde snake_case wire tags share the companion_ prefix on the shared remote proxy JSONL stream"
)]
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum CompanionBridgeCommand {
    CompanionActivate {
        #[serde(default)]
        request_id: Option<u64>,
        tier: String,
        #[serde(default)]
        idle_timeout_secs: Option<u64>,
        #[serde(default)]
        idle_timeout_ms: Option<u64>,
        #[serde(default)]
        allow_apps: Vec<String>,
        #[serde(default)]
        device_label: Option<String>,
        #[serde(default)]
        tcc: CompanionTccPermissions,
        #[serde(default)]
        overlay_connected: bool,
        #[serde(default)]
        overlay_owner_pid: Option<u32>,
        #[serde(default)]
        selection: Option<CompanionSelectionSnapshot>,
    },
    CompanionSetOverlayWindow {
        #[serde(default)]
        owner_pid: Option<u32>,
        #[serde(default)]
        window_id: Option<u64>,
    },
    /// Confirmation emitted by `Alan.app` after synchronizing the native click-through overlay
    /// window for a specific `CompanionOverlay` generation.
    CompanionOverlayAck {
        #[serde(default)]
        request_id: Option<u64>,
        generation: u64,
        displayed: bool,
        #[serde(default)]
        owner_pid: Option<u32>,
        #[serde(default)]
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
        #[serde(default)]
        clipboard_text: Option<String>,
        #[serde(default)]
        active_selection: Option<String>,
        #[serde(default)]
        source_app: Option<String>,
        #[serde(default)]
        source_window_title: Option<String>,
    },
    CompanionRevoke {
        #[serde(default)]
        reason: Option<String>,
    },
}

/// Outbound JSONL lifecycle/overlay event emitted on stdout to `Alan.app`.
#[allow(
    clippy::enum_variant_names,
    reason = "serde snake_case wire tags share the companion_ prefix on the shared remote proxy JSONL stream"
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum CompanionBridgeEvent {
    CompanionReady {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        session_id: String,
        tier: CompanionTier,
        transport: CompanionTransportKind,
        lease_expires_at: String,
        idle_timeout_secs: u64,
        allowlisted_apps: Vec<String>,
    },
    CompanionRefreshed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        session_id: String,
        lease_expires_at: String,
    },
    CompanionAllowlist {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        allowlisted_apps: Vec<String>,
    },
    CompanionOverlay {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        overlay: OverlayState,
    },
    CompanionRevoked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        reason: String,
    },
    CompanionError {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        reason: String,
    },
}

#[derive(Default)]
struct OverlayConfirmationState {
    cancelled: bool,
    pending: HashMap<u64, oneshot::Sender<bool>>,
}

/// Fail-closed round-trip coordinator requiring `Alan.app` to confirm that the native
/// click-through presence overlay window is actually displayed before desktop actuation runs.
#[derive(Clone, Default)]
pub(crate) struct OverlayConfirmationGate {
    inner: Arc<Mutex<OverlayConfirmationState>>,
    sink_attached: Arc<AtomicBool>,
}

impl OverlayConfirmationGate {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn mark_sink_attached(&self) {
        self.sink_attached.store(true, Ordering::Release);
    }

    pub(crate) fn is_sink_attached(&self) -> bool {
        self.sink_attached.load(Ordering::Acquire)
    }

    /// Forward `overlay` to `Alan.app` and, when `overlay.visible` is true, wait up to `timeout`
    /// for a matching `CompanionOverlayAck { displayed: true }` before allowing actuation.
    pub(crate) async fn sync_and_confirm(
        &self,
        request_id: Option<u64>,
        overlay: OverlayState,
        event_tx: &mpsc::UnboundedSender<CompanionBridgeEvent>,
        timeout: Duration,
    ) -> Result<(), DesktopBackendError> {
        let generation = overlay.generation;
        if !overlay.visible {
            let _ = event_tx.send(CompanionBridgeEvent::CompanionOverlay {
                request_id,
                overlay,
            });
            return Ok(());
        }

        let rx = {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.cancelled {
                return Err(DesktopBackendError::new(
                    ErrorCode::NoAccess,
                    "presence overlay host was revoked or disconnected",
                ));
            }
            let (tx, rx) = oneshot::channel();
            state.pending.insert(generation, tx);
            rx
        };

        if event_tx
            .send(CompanionBridgeEvent::CompanionOverlay {
                request_id,
                overlay,
            })
            .is_err()
        {
            self.remove_pending(generation);
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "presence overlay host disconnected",
            ));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "presence overlay host did not display the required visible indicator",
            )),
            Ok(Err(_)) => Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "presence overlay confirmation cancelled or host disconnected",
            )),
            Err(_) => {
                self.remove_pending(generation);
                Err(DesktopBackendError::new(
                    ErrorCode::NoAccess,
                    "timed out waiting for Alan.app to confirm visible presence overlay rendering",
                ))
            }
        }
    }

    /// Deliver `Alan.app`'s display confirmation for `generation`.
    pub(crate) fn resolve(&self, generation: u64, displayed: bool) {
        let waiter = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .remove(&generation);
        if let Some(tx) = waiter {
            let _ = tx.send(displayed);
        }
    }

    /// Immediately fail closed all waiting and future overlay confirmation requests on revoke/shutdown.
    pub(crate) fn cancel_all(&self) {
        let waiters: Vec<oneshot::Sender<bool>> = {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.cancelled = true;
            state.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in waiters {
            let _ = tx.send(false);
        }
    }

    fn remove_pending(&self, generation: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .remove(&generation);
    }
}

pub(crate) fn next_sliding_expiry_rfc3339(term_fs: &CompanionTermFs) -> String {
    let deadline =
        chrono::Utc::now() + chrono::Duration::from_std(term_fs.idle_timeout()).unwrap_or_default();
    deadline.to_rfc3339()
}

pub(crate) fn parse_revocation_reason(raw: Option<&str>) -> CompanionRevocationReason {
    match raw.map(str::trim).unwrap_or("client_toggle_off") {
        "screen_locked" | "screen_lock" => CompanionRevocationReason::ScreenLocked,
        "idle_timeout" => CompanionRevocationReason::IdleTimeout,
        "takeover" => CompanionRevocationReason::Takeover,
        "transport_disconnected" => CompanionRevocationReason::TransportDisconnected,
        "client_toggle_off" | "" => CompanionRevocationReason::ClientToggleOff,
        other => CompanionRevocationReason::ExplicitHostRevoke(other.to_string()),
    }
}

/// Write one serialized [`CompanionBridgeEvent`] JSON line to `out` and flush.
pub(crate) async fn write_bridge_event<W: AsyncWrite + Unpin>(
    out: &mut W,
    event: &CompanionBridgeEvent,
) -> Result<()> {
    let mut line = serde_json::to_string(event).context("serialize companion bridge event")?;
    line.push('\n');
    out.write_all(line.as_bytes())
        .await
        .context("write companion bridge event")?;
    out.flush().await.context("flush companion bridge event")?;
    Ok(())
}

/// Spawn a blocking stdin reader task yielding newline-delimited command strings until EOF.
pub(crate) fn spawn_stdin_lines() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        let mut line = String::new();
        loop {
            line.clear();
            match lock.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line.clone()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn overlay_confirmation_gate_fails_closed_until_gui_acknowledges_visible_display() {
        let gate = OverlayConfirmationGate::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let visible = OverlayState {
            enabled: true,
            visible: true,
            generation: 1,
            ..OverlayState::default()
        };

        // 1. GUI replies displayed=false (e.g. still Off before CompanionReady) -> fails closed.
        let (g1, tx1, v1) = (gate.clone(), tx.clone(), visible.clone());
        let waiter1 = tokio::spawn(async move {
            g1.sync_and_confirm(Some(10), v1, &tx1, Duration::from_secs(1))
                .await
        });
        match rx.recv().await.expect("overlay event") {
            CompanionBridgeEvent::CompanionOverlay {
                request_id,
                overlay,
            } => {
                assert_eq!(request_id, Some(10));
                assert_eq!(overlay.generation, 1);
                gate.resolve(overlay.generation, false);
            }
            other => panic!("expected CompanionOverlay, got: {other:?}"),
        }
        assert!(waiter1.await.unwrap().is_err());

        // 2. Stalled GUI event pump (no ack before timeout) -> fails closed.
        let v2 = OverlayState {
            generation: 2,
            ..visible.clone()
        };
        assert!(
            gate.sync_and_confirm(Some(10), v2, &tx, Duration::from_millis(40))
                .await
                .is_err()
        );
        let _ = rx.recv().await;

        // 3. GUI confirms displayed=true -> succeeds.
        let (g3, tx3, v3) = (
            gate.clone(),
            tx.clone(),
            OverlayState {
                generation: 3,
                ..visible.clone()
            },
        );
        let waiter3 = tokio::spawn(async move {
            g3.sync_and_confirm(Some(10), v3, &tx3, Duration::from_secs(1))
                .await
        });
        let _ = rx.recv().await.expect("overlay event 3");
        gate.resolve(3, true);
        assert!(waiter3.await.unwrap().is_ok());

        // 4. Revocation (`cancel_all`) immediately cancels waiting & subsequent confirmations.
        let (g4, tx4, v4) = (
            gate.clone(),
            tx.clone(),
            OverlayState {
                generation: 4,
                ..visible
            },
        );
        let waiter4 = tokio::spawn(async move {
            g4.sync_and_confirm(Some(10), v4, &tx4, Duration::from_secs(5))
                .await
        });
        let _ = rx.recv().await.expect("overlay event 4");
        gate.cancel_all();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), waiter4)
                .await
                .expect("cancel_all wakes waiter immediately")
                .unwrap()
                .is_err()
        );
    }
}
