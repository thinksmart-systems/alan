//! Wire protocol, stdio helpers, and fail-closed native overlay display confirmation gate
//! for [`super::CompanionBridgeSession`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(any(unix, test))]
use std::time::Duration;

#[cfg(any(unix, test))]
use alan_ap::ErrorCode;
use alan_service_manager::companion_term::{
    CompanionExportHandle, CompanionRevocationReason, CompanionSelectionSnapshot,
    CompanionTccPermissions, CompanionTermFs, CompanionTier, CompanionTransportKind,
};
#[cfg(any(unix, test))]
use alan_service_manager::desktopfs::DesktopBackendError;
use alan_service_manager::desktopfs::{
    DesktopPlatform, DesktopYieldRequirement, NshAgentBridge, OverlayState, TrustedOverlayWindow,
    UnixNshAgentBridge, default_platform,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Maximum time desktop actuation will wait for `Alan.app` to confirm that the native
/// click-through presence overlay window is visible on screen before failing closed.
#[cfg(unix)]
pub(crate) const OVERLAY_ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// Shared mutex holding the active trusted Companion overlay window identity for hit-test exclusion.
pub(crate) type SharedTrustedOverlay = Arc<std::sync::Mutex<Option<TrustedOverlayWindow>>>;

/// Factory returning `(DesktopPlatform, NshAgentBridge)` for one companion activation.
pub(crate) type PlatformFactory = Arc<
    dyn Fn(
            Option<u64>,
            bool,
            SharedTrustedOverlay,
            OverlayConfirmationGate,
            mpsc::UnboundedSender<CompanionBridgeEvent>,
        ) -> (Arc<dyn DesktopPlatform>, Arc<dyn NshAgentBridge>)
        + Send
        + Sync,
>;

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
    CompanionApproveYield {
        yield_id: String,
    },
    CompanionDenyYield {
        yield_id: String,
    },
    CompanionReleaseTakeover,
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
    CompanionYields {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        pending_yields: Vec<DesktopYieldRequirement>,
    },
    CompanionYieldResolved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        yield_id: String,
        approved: bool,
    },
    CompanionTakeoverReleased {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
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
    #[cfg(any(unix, test))]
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

    #[cfg(unix)]
    pub(crate) fn mark_sink_attached(&self) {
        self.sink_attached.store(true, Ordering::Release);
    }

    pub(crate) fn is_sink_attached(&self) -> bool {
        self.sink_attached.load(Ordering::Acquire)
    }

    /// Forward `overlay` to `Alan.app` and, when `overlay.visible` is true, wait up to `timeout`
    /// for a matching `CompanionOverlayAck { displayed: true }` before allowing actuation.
    #[cfg(any(unix, test))]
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
            #[cfg(any(unix, test))]
            {
                state.cancelled = true;
            }
            state.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in waiters {
            let _ = tx.send(false);
        }
    }

    #[cfg(any(unix, test))]
    fn remove_pending(&self, generation: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .remove(&generation);
    }
}

pub(crate) fn spawn_desktop_watchers(
    handle: &CompanionExportHandle,
    request_id: Option<u64>,
    overlay_sink_attached: bool,
    event_tx: &mpsc::UnboundedSender<CompanionBridgeEvent>,
) -> (
    Option<tokio::task::JoinHandle<()>>,
    tokio::task::JoinHandle<()>,
) {
    let overlay_task = if overlay_sink_attached {
        None
    } else {
        let mut overlay_rx = handle.term_fs().desktop().subscribe_overlay();
        let overlay_tx = event_tx.clone();
        Some(tokio::spawn(async move {
            while overlay_rx.changed().await.is_ok() {
                let overlay = overlay_rx.borrow().clone();
                if overlay_tx
                    .send(CompanionBridgeEvent::CompanionOverlay {
                        request_id,
                        overlay,
                    })
                    .is_err()
                {
                    break;
                }
            }
        }))
    };
    let mut yields_rx = handle.term_fs().desktop().subscribe_yields();
    let yields_tx = event_tx.clone();
    let yields_task = tokio::spawn(async move {
        let initial = yields_rx.borrow().clone();
        if !initial.is_empty()
            && yields_tx
                .send(CompanionBridgeEvent::CompanionYields {
                    request_id,
                    pending_yields: initial,
                })
                .is_err()
        {
            return;
        }
        while yields_rx.changed().await.is_ok() {
            let pending_yields = yields_rx.borrow().clone();
            if yields_tx
                .send(CompanionBridgeEvent::CompanionYields {
                    request_id,
                    pending_yields,
                })
                .is_err()
            {
                break;
            }
        }
    });
    (overlay_task, yields_task)
}

pub(crate) async fn resolve_desktop_yield_command(
    handle: Option<&CompanionExportHandle>,
    request_id: Option<u64>,
    yield_id: String,
    approve: bool,
    event_tx: &mpsc::UnboundedSender<CompanionBridgeEvent>,
) {
    let Some(handle) = handle else {
        let _ = event_tx.send(CompanionBridgeEvent::CompanionError {
            request_id: None,
            reason: "companion mode is not active".into(),
        });
        return;
    };
    let desktop = handle.term_fs().desktop();
    let res = if approve {
        desktop.approve_yield(&yield_id).await
    } else {
        desktop.deny_yield(&yield_id).await
    };
    match res {
        Ok(_) => {
            let _ = event_tx.send(CompanionBridgeEvent::CompanionYieldResolved {
                request_id,
                yield_id,
                approved: approve,
            });
        }
        Err(code) => {
            let verb = if approve { "approve" } else { "deny" };
            let _ = event_tx.send(CompanionBridgeEvent::CompanionError {
                request_id,
                reason: format!("{verb} desktop yield `{yield_id}` failed: {code:?}"),
            });
        }
    }
}

pub(crate) async fn teardown_export_handle(
    handle: CompanionExportHandle,
    trusted_overlay: &SharedTrustedOverlay,
    reason: CompanionRevocationReason,
) {
    *trusted_overlay
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    handle
        .term_fs()
        .desktop()
        .set_trusted_overlay_window(None)
        .await;
    match reason {
        CompanionRevocationReason::ClientToggleOff => handle.toggle_off().await,
        CompanionRevocationReason::ScreenLocked => handle.on_screen_lock().await,
        CompanionRevocationReason::Takeover => handle.on_takeover().await,
        other => {
            handle.term_fs().revoke(other).await;
            handle.close().await;
        }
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

/// Attach the fail-closed GUI `OverlayConfirmationGate` sink to [`LinuxSysFsDesktopPlatform`]
/// so compositors without native `/mnt/sys/security/ctl` overlay (e.g. Step 2 `niri` with
/// `Alan.app`'s `zwlr-layer-shell-v1` fallback) confirm visible presence before actuation.
#[cfg(any(target_os = "linux", all(unix, test)))]
pub(crate) fn attach_linux_overlay_sink(
    platform: alan_service_manager::desktopfs::platform_linux::LinuxSysFsDesktopPlatform,
    request_id: Option<u64>,
    overlay_gate: OverlayConfirmationGate,
    event_tx: mpsc::UnboundedSender<CompanionBridgeEvent>,
) -> alan_service_manager::desktopfs::platform_linux::LinuxSysFsDesktopPlatform {
    overlay_gate.mark_sink_attached();
    let sink: alan_service_manager::desktopfs::platform_linux::LinuxOverlaySink =
        Arc::new(move |state| {
            let overlay = state.clone();
            let gate = overlay_gate.clone();
            let tx = event_tx.clone();
            Box::pin(async move {
                gate.sync_and_confirm(request_id, overlay, &tx, OVERLAY_ACK_TIMEOUT)
                    .await
            })
        });
    platform.with_overlay_sink(sink)
}

pub(crate) fn platform_factory_with_discovery_dirs(
    explicit_discovery_dirs: Vec<PathBuf>,
) -> PlatformFactory {
    Arc::new(
        move |request_id, overlay_connected, trusted_overlay, overlay_gate, event_tx| {
            #[cfg(target_os = "macos")]
            let platform: Arc<dyn DesktopPlatform> = if overlay_connected {
                overlay_gate.mark_sink_attached();
                let sink: alan_service_manager::desktopfs::platform_macos::OverlaySyncSink =
                    Arc::new(move |state| {
                        let overlay = state.clone();
                        let gate = overlay_gate.clone();
                        let tx = event_tx.clone();
                        Box::pin(async move {
                            gate.sync_and_confirm(request_id, overlay, &tx, OVERLAY_ACK_TIMEOUT)
                                .await
                        })
                    });
                Arc::new(
                    alan_service_manager::desktopfs::platform_macos::MacOsDesktopPlatform::with_overlay_host(
                        sink,
                        trusted_overlay,
                    ),
                )
            } else {
                let _ = (request_id, trusted_overlay, overlay_gate, event_tx);
                default_platform()
            };
            #[cfg(target_os = "linux")]
            let platform: Arc<dyn DesktopPlatform> = {
                let _ = trusted_overlay;
                if let Some(sysfs) =
                    alan_service_manager::desktopfs::platform_linux::LinuxSysFsDesktopPlatform::try_default()
                {
                    if overlay_connected {
                        Arc::new(attach_linux_overlay_sink(
                            sysfs,
                            request_id,
                            overlay_gate,
                            event_tx,
                        ))
                    } else {
                        let _ = (request_id, overlay_gate, event_tx);
                        Arc::new(sysfs)
                    }
                } else {
                    let _ = (request_id, overlay_connected, overlay_gate, event_tx);
                    default_platform()
                }
            };
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let platform: Arc<dyn DesktopPlatform> = {
                let _ = (
                    request_id,
                    overlay_connected,
                    trusted_overlay,
                    overlay_gate,
                    event_tx,
                );
                default_platform()
            };
            let env_dirs = std::env::var_os(
                super::super::fileserver_desktop::ENV_DESKTOPFS_NSH_DISCOVERY_DIRS,
            );
            let discovery_dirs = super::super::fileserver_desktop::resolve_discovery_dirs(
                &explicit_discovery_dirs,
                env_dirs.as_deref(),
            );
            let nsh_bridge: Arc<dyn NshAgentBridge> =
                Arc::new(UnixNshAgentBridge::new(discovery_dirs));
            (platform, nsh_bridge)
        },
    )
}

pub(crate) fn default_platform_factory() -> PlatformFactory {
    platform_factory_with_discovery_dirs(Vec::new())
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

    #[tokio::test]
    async fn stalled_allow_app_discovery_does_not_block_immediate_takeover_revocation() {
        use alan_os_host::HostEndpointPaths;
        use alan_service_manager::companion_term::{
            CompanionTermConfig, CompanionTermFs, spawn_companion_export,
        };
        use alan_service_manager::desktopfs::{
            DesktopActionRequest, DesktopAppRecord, DesktopCancelSignal, DesktopScreenCapture,
            DesktopSnapshot, DesktopWindowInfo, MemoryNshAgentBridge, SecureInputState,
        };
        use async_trait::async_trait;
        use tokio::io::BufReader;

        struct StalledDiscoveryPlatform;

        #[async_trait]
        impl DesktopPlatform for StalledDiscoveryPlatform {
            fn platform_name(&self) -> &'static str {
                "stalled-test"
            }
            async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError> {
                std::future::pending().await
            }
            async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError> {
                Ok(Vec::new())
            }
            async fn capture_screen(
                &self,
                _window_id: Option<u64>,
            ) -> Result<DesktopScreenCapture, DesktopBackendError> {
                Err(DesktopBackendError::new(ErrorCode::Unsupported, "test"))
            }
            async fn accessibility_snapshot(
                &self,
                _app: &DesktopAppRecord,
            ) -> Result<DesktopSnapshot, DesktopBackendError> {
                Err(DesktopBackendError::new(ErrorCode::Unsupported, "test"))
            }
            async fn accessibility_act(
                &self,
                _app: &DesktopAppRecord,
                _request: &DesktopActionRequest,
                _cancel: DesktopCancelSignal,
            ) -> Result<serde_json::Value, DesktopBackendError> {
                Err(DesktopBackendError::new(ErrorCode::Unsupported, "test"))
            }
            async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError> {
                Ok(SecureInputState::Inactive)
            }
            async fn sync_overlay(&self, _state: &OverlayState) -> Result<(), DesktopBackendError> {
                Ok(())
            }
            async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError> {
                Ok(())
            }
        }

        let term_fs = Arc::new(
            CompanionTermFs::from_platform(
                Arc::new(StalledDiscoveryPlatform),
                Arc::new(MemoryNshAgentBridge::new()),
                vec!["com.apple.TextEdit".to_string()],
                CompanionTermConfig::tier2_interactive(),
            )
            .expect("build term_fs"),
        );
        let noop_refresher: alan_service_manager::companion_term::CompanionActivityRefresher =
            Arc::new(|_| Box::pin(async { Ok(String::new()) }));
        let (client_stream, _server_stream) = tokio::io::duplex(4096);
        let (read_half, write_half) = tokio::io::split(client_stream);
        let handle = spawn_companion_export(
            Arc::clone(&term_fs),
            BufReader::new(read_half),
            write_half,
            "companion-stalled-allow".to_string(),
            "2026-12-24T16:30:00Z".to_string(),
            noop_refresher,
        );

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
        let mut session = super::super::CompanionBridgeSession::with_platform_factory(
            super::super::CompanionExportTarget::Local {
                paths,
                default_device_label: "primary-macbook".to_string(),
            },
            event_tx,
            default_platform_factory(),
        );
        let (_revoked_tx, revoked_rx) = oneshot::channel();
        session.install_active_for_test(handle, Some(88), revoked_rx);

        // 1. Live allow_app with stalled discovery MUST return immediately without blocking loop.
        tokio::time::timeout(
            Duration::from_millis(200),
            session.handle_command(CompanionBridgeCommand::CompanionAllowApp {
                app_id: "com.apple.Notes".to_string(),
            }),
        )
        .await
        .expect("CompanionAllowApp must not block the bridge command loop");

        // 2. Takeover revocation MUST abort stalled discovery and revoke `/mnt/term` immediately.
        tokio::time::timeout(
            Duration::from_millis(500),
            session.handle_command(CompanionBridgeCommand::CompanionRevoke {
                reason: Some("takeover".to_string()),
            }),
        )
        .await
        .expect("Takeover must complete immediately despite stalled allow_app discovery");

        assert!(term_fs.is_revoked_or_expired());
        match event_rx.recv().await.expect("revoked event") {
            CompanionBridgeEvent::CompanionRevoked { request_id, reason } => {
                assert_eq!(request_id, Some(88));
                assert_eq!(reason, "takeover");
            }
            other => panic!("expected CompanionRevoked(takeover, 88), got: {other:?}"),
        }
    }

    #[tokio::test]
    async fn selection_update_during_pending_activation_applies_to_pending_term_fs() {
        use alan_os_host::HostEndpointPaths;
        use alan_service_manager::companion_term::{
            CompanionTermConfig, CompanionTermFs, spawn_companion_export,
        };
        use alan_service_manager::desktopfs::{MemoryDesktopPlatform, MemoryNshAgentBridge};
        use tokio::io::BufReader;

        let term_fs = Arc::new(
            CompanionTermFs::from_platform(
                Arc::new(MemoryDesktopPlatform::new()),
                Arc::new(MemoryNshAgentBridge::new()),
                Vec::new(),
                CompanionTermConfig::tier1_read_only(),
            )
            .expect("build term_fs"),
        );
        let noop_refresher: alan_service_manager::companion_term::CompanionActivityRefresher =
            Arc::new(|_| Box::pin(async { Ok(String::new()) }));
        let (client_stream, _server_stream) = tokio::io::duplex(4096);
        let (read_half, write_half) = tokio::io::split(client_stream);
        let handle = spawn_companion_export(
            Arc::clone(&term_fs),
            BufReader::new(read_half),
            write_half,
            "companion-pending-sel".to_string(),
            "2026-12-24T16:40:00Z".to_string(),
            noop_refresher,
        );

        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
        let mut session = super::super::CompanionBridgeSession::with_platform_factory(
            super::super::CompanionExportTarget::Local {
                paths,
                default_device_label: "primary-macbook".to_string(),
            },
            event_tx,
            default_platform_factory(),
        );
        session.enqueue_completed_pending_for_test(handle, Some(95));
        session
            .handle_command(CompanionBridgeCommand::CompanionSetSelection {
                clipboard_text: Some("updated-during-handshake".to_string()),
                active_selection: None,
                source_app: Some("Notes".to_string()),
                source_window_title: None,
            })
            .await;

        let fs: Arc<dyn alan_ap::FileServer> = term_fs.clone();
        let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(fs));
        let raw_bytes = shell
            .cat("/selection")
            .await
            .expect("read /selection from pending term_fs");
        let raw = String::from_utf8(raw_bytes).expect("utf8 /selection");
        assert!(
            raw.contains("updated-during-handshake"),
            "expected updated selection on pending term_fs, got: {raw}"
        );
        session.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn linux_sysfs_overlay_sink_routes_through_overlay_confirmation_gate() {
        use alan_service_manager::desktopfs::platform_linux::LinuxSysFsDesktopPlatform;
        use alan_service_manager::sysfs::{
            AlanSysCompositorService, NiriCompositorBackend, NiriCompositorConfig, SysMountPolicy,
        };

        let dir = tempfile::tempdir_in("/tmp").expect("sysfs tempdir");
        let sys_dir = dir.path().join("sys");
        let backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig::default()));
        let service =
            AlanSysCompositorService::bind(sys_dir.clone(), backend, SysMountPolicy::read_write())
                .expect("bind niri sys compositor");

        let gate = OverlayConfirmationGate::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let platform = attach_linux_overlay_sink(
            LinuxSysFsDesktopPlatform::from_socket_dir(sys_dir),
            Some(77),
            gate.clone(),
            tx,
        );
        assert!(gate.is_sink_attached());

        let overlay = OverlayState {
            visible: true,
            click_through: true,
            generation: 11,
            ..OverlayState::default()
        };
        let gate_ok = gate.clone();
        let ack_task = tokio::spawn(async move {
            match rx.recv().await {
                Some(CompanionBridgeEvent::CompanionOverlay {
                    request_id,
                    overlay,
                }) => {
                    assert_eq!(request_id, Some(77));
                    assert!(overlay.visible);
                    assert_eq!(overlay.generation, 11);
                    gate_ok.resolve(overlay.generation, true);
                }
                other => panic!("expected CompanionOverlay, got: {other:?}"),
            }
            // Second visible sync rejected by GUI -> must fail closed.
            if let Some(CompanionBridgeEvent::CompanionOverlay { overlay, .. }) = rx.recv().await {
                gate_ok.resolve(overlay.generation, false);
            }
        });

        platform
            .sync_overlay(&overlay)
            .await
            .expect("confirmed LayerShell fallback must succeed");

        let denied = OverlayState {
            visible: true,
            click_through: true,
            generation: 12,
            ..OverlayState::default()
        };
        let err = platform
            .sync_overlay(&denied)
            .await
            .expect_err("unconfirmed overlay ack(false) must fail closed");
        assert_eq!(err.code, ErrorCode::NoAccess);
        let _ = ack_task.await;
        service.shutdown().await;
    }
}
