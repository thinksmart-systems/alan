//! Shared JSONL stdin/stdout Owner Companion `/mnt/term` bridge for `Alan.app`.
//!
//! Used by both production transports so `apps/alan-gui` drives `/mnt/term` with zero
//! direct dependency on `alan-os-host` or `alan-service-manager`:
//! 1. Local Unix socket attachments (`alan remote companion-bridge --runtime-dir <dir>`), and
//! 2. Remote ADR-0072 Iroh QUIC attachments (`alan remote proxy <peer>` over the existing
//!    authenticated `alan/ap/1` connection).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_os_host::remote_iroh::RemoteAttachedNamespace;
use alan_os_host::{HostEndpointPaths, LocalAttachment};
use alan_service_manager::companion_term::{
    CompanionExportHandle, CompanionRevocationReason, CompanionSelectionSnapshot,
    CompanionTccPermissions, CompanionTermConfig, CompanionTermFs, CompanionTier,
    CompanionTransportKind,
};
use alan_service_manager::desktopfs::{
    DesktopPlatform, NshAgentBridge, OverlayState, TrustedOverlayWindow, UnixNshAgentBridge,
    default_platform,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const STREAM_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(150);
const HOST_REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
const ACTIVATION_EXPORT_TIMEOUT: Duration = Duration::from_secs(15);

/// Shared mutex holding the active trusted Companion overlay window identity for hit-test exclusion.
pub(crate) type SharedTrustedOverlay = Arc<std::sync::Mutex<Option<TrustedOverlayWindow>>>;

/// Factory returning `(DesktopPlatform, NshAgentBridge)` for one companion activation.
pub(crate) type PlatformFactory = Arc<
    dyn Fn(
            bool,
            SharedTrustedOverlay,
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

/// Transport target behind a [`CompanionBridgeSession`].
#[derive(Clone)]
pub(crate) enum CompanionExportTarget {
    Local {
        paths: HostEndpointPaths,
        default_device_label: String,
    },
    Remote {
        attached: Arc<RemoteAttachedNamespace>,
    },
}

impl CompanionExportTarget {
    fn transport_kind(&self) -> CompanionTransportKind {
        match self {
            Self::Local { .. } => CompanionTransportKind::LocalUnix,
            Self::Remote { .. } => CompanionTransportKind::IrohQuic,
        }
    }

    async fn export(
        &self,
        term_fs: Arc<CompanionTermFs>,
        device_label_override: Option<String>,
    ) -> Result<CompanionExportHandle> {
        match self {
            Self::Local {
                paths,
                default_device_label,
            } => {
                let label = device_label_override
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| default_device_label.clone());
                LocalAttachment::new(paths.clone())
                    .export_companion_term(term_fs, label)
                    .await
            }
            Self::Remote { attached } => attached.export_companion_term(term_fs).await,
        }
    }
}

struct ActiveExport {
    request_id: Option<u64>,
    handle: CompanionExportHandle,
    allowlisted_apps: Vec<String>,
    trusted_overlay: SharedTrustedOverlay,
    overlay_task: JoinHandle<()>,
    revoked_task: JoinHandle<()>,
    refresh_task: Option<JoinHandle<()>>,
    revoked_rx: oneshot::Receiver<CompanionRevocationReason>,
}

impl ActiveExport {
    fn abort_aux_tasks(&self) {
        self.overlay_task.abort();
        self.revoked_task.abort();
        if let Some(refresh_task) = self.refresh_task.as_ref() {
            refresh_task.abort();
        }
    }
}

struct CompletedActivation {
    request_id: Option<u64>,
    handle: CompanionExportHandle,
    allowlisted_apps: Vec<String>,
    trusted_overlay: SharedTrustedOverlay,
    idle_timeout: Duration,
}

struct PendingActivation {
    seq: u64,
    request_id: Option<u64>,
    had_previous: bool,
    task: JoinHandle<()>,
}

/// Live state machine managing at most one active `/mnt/term` export per bridge process.
pub(crate) struct CompanionBridgeSession {
    target: CompanionExportTarget,
    platform_factory: PlatformFactory,
    event_tx: mpsc::UnboundedSender<CompanionBridgeEvent>,
    active: Option<ActiveExport>,
    pending_activation: Option<PendingActivation>,
    next_activation_seq: u64,
    activation_tx: mpsc::UnboundedSender<(u64, Result<CompletedActivation, String>)>,
    activation_rx: mpsc::UnboundedReceiver<(u64, Result<CompletedActivation, String>)>,
}

impl CompanionBridgeSession {
    pub(crate) fn with_platform_factory(
        target: CompanionExportTarget,
        event_tx: mpsc::UnboundedSender<CompanionBridgeEvent>,
        platform_factory: PlatformFactory,
    ) -> Self {
        let (activation_tx, activation_rx) = mpsc::unbounded_channel();
        Self {
            target,
            platform_factory,
            event_tx,
            active: None,
            pending_activation: None,
            next_activation_seq: 0,
            activation_tx,
            activation_rx,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn has_pending_activation(&self) -> bool {
        self.pending_activation.is_some()
    }

    #[cfg(test)]
    pub(crate) fn install_active_for_test(
        &mut self,
        handle: CompanionExportHandle,
        request_id: Option<u64>,
        revoked_rx: oneshot::Receiver<CompanionRevocationReason>,
    ) {
        self.active = Some(ActiveExport {
            request_id,
            handle,
            allowlisted_apps: Vec::new(),
            trusted_overlay: Arc::new(std::sync::Mutex::new(None)),
            overlay_task: tokio::spawn(async {}),
            revoked_task: tokio::spawn(async {}),
            refresh_task: None,
            revoked_rx,
        });
    }

    pub(crate) async fn handle_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        match serde_json::from_str::<CompanionBridgeCommand>(trimmed) {
            Ok(cmd) => self.handle_command(cmd).await,
            Err(err) => {
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                    request_id: self.active.as_ref().and_then(|a| a.request_id),
                    reason: format!("invalid companion command: {err}"),
                });
            }
        }
    }

    pub(crate) async fn handle_command(&mut self, cmd: CompanionBridgeCommand) {
        match cmd {
            CompanionBridgeCommand::CompanionActivate {
                request_id,
                tier,
                idle_timeout_secs,
                idle_timeout_ms,
                allow_apps,
                device_label,
                tcc,
                overlay_connected,
                overlay_owner_pid,
                selection,
            } => {
                self.activate(
                    request_id,
                    &tier,
                    idle_timeout_secs,
                    idle_timeout_ms,
                    allow_apps,
                    device_label,
                    tcc,
                    overlay_connected,
                    overlay_owner_pid,
                    selection,
                )
                .await;
            }
            CompanionBridgeCommand::CompanionSetOverlayWindow {
                owner_pid,
                window_id,
            } => {
                if let Some(active) = self.active.as_ref() {
                    let next = if owner_pid.is_some() || window_id.is_some() {
                        Some(TrustedOverlayWindow {
                            owner_pid,
                            window_id,
                        })
                    } else {
                        None
                    };
                    *active
                        .trusted_overlay
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
                    active
                        .handle
                        .term_fs()
                        .desktop()
                        .set_trusted_overlay_window(next)
                        .await;
                }
            }
            CompanionBridgeCommand::CompanionTouchActivity => {
                let Some(active) = self.active.as_mut() else {
                    return;
                };
                if !active.handle.term_fs().touch_activity() {
                    self.revoke_current(CompanionRevocationReason::IdleTimeout)
                        .await;
                    return;
                }
                // Run Workstation Host refresh I/O in a cancellable background task so a stalled
                // remote host acknowledgement never blocks Takeover, screen-lock, or toggle-off.
                if active
                    .refresh_task
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
                {
                    return;
                }
                let refresh_fut = active.handle.refresh_host_future();
                let term_fs = Arc::clone(active.handle.term_fs());
                let session_id = active.handle.session_id.clone();
                let request_id = active.request_id;
                let event_tx = self.event_tx.clone();
                active.refresh_task = Some(tokio::spawn(async move {
                    match tokio::time::timeout(HOST_REFRESH_TIMEOUT, refresh_fut).await {
                        Ok(Ok(updated_expires_at)) => {
                            let expires = if updated_expires_at.trim().is_empty() {
                                next_sliding_expiry_rfc3339(&term_fs)
                            } else {
                                updated_expires_at
                            };
                            let _ = event_tx.send(CompanionBridgeEvent::CompanionRefreshed {
                                request_id,
                                session_id,
                                lease_expires_at: expires,
                            });
                        }
                        Ok(Err(code)) => {
                            term_fs
                                .revoke(CompanionRevocationReason::ExplicitHostRevoke(format!(
                                    "refresh rejected: {code:?}"
                                )))
                                .await;
                        }
                        Err(_) => {
                            tracing::warn!(
                                session_id,
                                "companion host activity refresh timed out; waiting for next human activity or lease expiry"
                            );
                        }
                    }
                }));
            }
            CompanionBridgeCommand::CompanionAllowApp { app_id } => {
                let Some(active) = self.active.as_mut() else {
                    let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                        request_id: None,
                        reason: "companion mode is not active".into(),
                    });
                    return;
                };
                let request_id = active.request_id;
                match active.handle.term_fs().allow_app(&app_id).await {
                    Ok(normalized) => {
                        if !active
                            .allowlisted_apps
                            .iter()
                            .any(|existing| existing.eq_ignore_ascii_case(&normalized))
                        {
                            active.allowlisted_apps.push(normalized);
                            active.allowlisted_apps.sort();
                        }
                        let _ = self
                            .event_tx
                            .send(CompanionBridgeEvent::CompanionAllowlist {
                                request_id,
                                allowlisted_apps: active.allowlisted_apps.clone(),
                            });
                    }
                    Err(code) => {
                        let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                            request_id,
                            reason: format!(
                                "cannot allow app `{app_id}` over /mnt/term ({code:?})"
                            ),
                        });
                    }
                }
            }
            CompanionBridgeCommand::CompanionDisallowApp { app_id } => {
                let Some(active) = self.active.as_mut() else {
                    return;
                };
                let request_id = active.request_id;
                let _ = active.handle.term_fs().disallow_app(&app_id).await;
                active
                    .allowlisted_apps
                    .retain(|existing| !existing.eq_ignore_ascii_case(&app_id));
                let _ = self
                    .event_tx
                    .send(CompanionBridgeEvent::CompanionAllowlist {
                        request_id,
                        allowlisted_apps: active.allowlisted_apps.clone(),
                    });
            }
            CompanionBridgeCommand::CompanionSetSelection {
                clipboard_text,
                active_selection,
                source_app,
                source_window_title,
            } => {
                if let Some(active) = self.active.as_ref() {
                    active
                        .handle
                        .term_fs()
                        .set_selection(CompanionSelectionSnapshot::new(
                            clipboard_text,
                            active_selection,
                            source_app,
                            source_window_title,
                        ));
                }
            }
            CompanionBridgeCommand::CompanionRevoke { reason } => {
                let parsed = parse_revocation_reason(reason.as_deref());
                self.revoke_current(parsed).await;
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "wire fields unpacked directly from CompanionBridgeCommand::CompanionActivate"
    )]
    async fn activate(
        &mut self,
        request_id: Option<u64>,
        tier_raw: &str,
        idle_timeout_secs: Option<u64>,
        idle_timeout_ms: Option<u64>,
        allow_apps: Vec<String>,
        device_label: Option<String>,
        tcc: CompanionTccPermissions,
        overlay_connected: bool,
        overlay_owner_pid: Option<u32>,
        selection: Option<CompanionSelectionSnapshot>,
    ) {
        let tier = match CompanionTier::parse_wire_token(tier_raw) {
            Ok(tier) => tier,
            Err(_) => {
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                    request_id,
                    reason: format!("invalid companion tier `{tier_raw}`"),
                });
                return;
            }
        };
        let idle_timeout = if let Some(ms) = idle_timeout_ms {
            Duration::from_millis(ms)
        } else if let Some(secs) = idle_timeout_secs {
            Duration::from_secs(secs)
        } else {
            alan_service_manager::companion_term::DEFAULT_COMPANION_IDLE_TIMEOUT
        };

        let mut cfg = CompanionTermConfig {
            tier,
            idle_timeout,
            tcc,
            initial_selection: selection,
        };
        if cfg.initial_selection.is_none() {
            cfg.initial_selection = Some(CompanionSelectionSnapshot::new(None, None, None, None));
        }

        let initial_trusted_overlay =
            (overlay_connected && overlay_owner_pid.is_some()).then_some(TrustedOverlayWindow {
                owner_pid: overlay_owner_pid,
                window_id: None,
            });
        let trusted_overlay: SharedTrustedOverlay =
            Arc::new(std::sync::Mutex::new(initial_trusted_overlay.clone()));
        let (platform, nsh_bridge) = (self.platform_factory)(
            overlay_connected,
            Arc::clone(&trusted_overlay),
            self.event_tx.clone(),
        );
        let term_fs = match CompanionTermFs::from_platform(
            platform,
            nsh_bridge,
            allow_apps.clone(),
            cfg,
        ) {
            Ok(fs) => Arc::new(fs),
            Err(code) => {
                let detail = if tier == CompanionTier::Tier2Interactive
                    && (!tcc.screen_recording || !tcc.accessibility)
                {
                    "Tier 2 interactive companion requires macOS Screen Recording and Accessibility TCC permissions".to_string()
                } else {
                    format!("companion configuration rejected ({code:?})")
                };
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                    request_id,
                    reason: detail,
                });
                return;
            }
        };
        if initial_trusted_overlay.is_some() {
            term_fs
                .desktop()
                .set_trusted_overlay_window(initial_trusted_overlay)
                .await;
        }

        // Cancel any in-flight activation and tear down any previous export cleanly before
        // starting the replacement export asynchronously so `listener.accept()`, revocation,
        // and shutdown remain responsive while awaiting host acknowledgement.
        if let Some(prev_pending) = self.pending_activation.take() {
            prev_pending.task.abort();
        }
        let had_previous = if let Some(prev) = self.active.take() {
            prev.abort_aux_tasks();
            *prev
                .trusted_overlay
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            prev.handle
                .term_fs()
                .desktop()
                .set_trusted_overlay_window(None)
                .await;
            prev.handle.toggle_off().await;
            true
        } else {
            false
        };

        let effective_apps = if tier == CompanionTier::Tier2Interactive {
            allow_apps
        } else {
            Vec::new()
        };
        self.next_activation_seq = self.next_activation_seq.saturating_add(1);
        let seq = self.next_activation_seq;
        let target = self.target.clone();
        let activation_tx = self.activation_tx.clone();
        let task = tokio::spawn(async move {
            let exported = tokio::time::timeout(
                ACTIVATION_EXPORT_TIMEOUT,
                target.export(Arc::clone(&term_fs), device_label),
            )
            .await;
            let outcome = match exported {
                Ok(Ok(handle)) => Ok(CompletedActivation {
                    request_id,
                    handle,
                    allowlisted_apps: effective_apps,
                    trusted_overlay,
                    idle_timeout,
                }),
                Ok(Err(err)) => Err(format!("{err:#}")),
                Err(_) => Err(format!(
                    "companion activation timed out after {}s waiting for Workstation Host",
                    ACTIVATION_EXPORT_TIMEOUT.as_secs()
                )),
            };
            let _ = activation_tx.send((seq, outcome));
        });
        self.pending_activation = Some(PendingActivation {
            seq,
            request_id,
            had_previous,
            task,
        });
    }

    /// Cancel-safe poll for an in-flight asynchronous Companion activation.
    pub(crate) async fn poll_pending_activation(&mut self) {
        let Some((seq, outcome)) = self.activation_rx.recv().await else {
            return;
        };
        let is_current = self
            .pending_activation
            .as_ref()
            .is_some_and(|pending| pending.seq == seq);
        if !is_current {
            if let Ok(completed) = outcome {
                completed.handle.toggle_off().await;
            }
            return;
        }
        let Some(pending) = self.pending_activation.take() else {
            if let Ok(completed) = outcome {
                completed.handle.toggle_off().await;
            }
            return;
        };
        match outcome {
            Ok(completed) => {
                let request_id = completed.request_id;
                let mut overlay_rx = completed.handle.term_fs().desktop().subscribe_overlay();
                let overlay_tx = self.event_tx.clone();
                let overlay_task = tokio::spawn(async move {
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
                });

                let (revoked_tx, revoked_rx) = oneshot::channel();
                let watch_fs = Arc::clone(completed.handle.term_fs());
                let revoked_task = tokio::spawn(async move {
                    let reason = watch_fs.wait_until_revoked_or_idle_expired().await;
                    let _ = revoked_tx.send(reason);
                });

                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionReady {
                    request_id,
                    session_id: completed.handle.session_id.clone(),
                    tier: completed.handle.tier,
                    transport: self.target.transport_kind(),
                    lease_expires_at: completed.handle.lease_expires_at.clone(),
                    idle_timeout_secs: completed.idle_timeout.as_secs(),
                    allowlisted_apps: completed.allowlisted_apps.clone(),
                });

                self.active = Some(ActiveExport {
                    request_id,
                    handle: completed.handle,
                    allowlisted_apps: completed.allowlisted_apps,
                    trusted_overlay: completed.trusted_overlay,
                    overlay_task,
                    revoked_task,
                    refresh_task: None,
                    revoked_rx,
                });
            }
            Err(reason) => {
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                    request_id: pending.request_id,
                    reason,
                });
                if pending.had_previous {
                    let _ = self.event_tx.send(CompanionBridgeEvent::CompanionRevoked {
                        request_id: pending.request_id,
                        reason: "transport_disconnected".to_string(),
                    });
                }
            }
        }
    }

    /// Detect when the active export expired locally, was revoked, or its reverse stream closed.
    pub(crate) async fn poll_active_exit(&mut self) {
        let detected_reason = match self.active.as_mut() {
            Some(active) => match active.revoked_rx.try_recv() {
                Ok(reason) => Some(reason),
                Err(oneshot::error::TryRecvError::Closed) => {
                    Some(CompanionRevocationReason::TransportDisconnected)
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    if active.handle.term_fs().is_revoked_or_expired() {
                        Some(CompanionRevocationReason::IdleTimeout)
                    } else if active.handle.is_finished() {
                        Some(CompanionRevocationReason::TransportDisconnected)
                    } else {
                        None
                    }
                }
            },
            None => None,
        };
        if let Some(reason) = detected_reason {
            self.revoke_current(reason).await;
        }
    }

    pub(crate) async fn revoke_current(&mut self, reason: CompanionRevocationReason) {
        let cancelled_pending = self.pending_activation.take().map(|pending| {
            pending.task.abort();
            pending.request_id
        });
        let Some(active) = self.active.take() else {
            if let Some(request_id) = cancelled_pending {
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionRevoked {
                    request_id,
                    reason: reason.to_string(),
                });
            }
            return;
        };
        active.abort_aux_tasks();
        *active
            .trusted_overlay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        active
            .handle
            .term_fs()
            .desktop()
            .set_trusted_overlay_window(None)
            .await;
        let reason_str = reason.to_string();
        match reason {
            CompanionRevocationReason::ClientToggleOff => active.handle.toggle_off().await,
            CompanionRevocationReason::ScreenLocked => active.handle.on_screen_lock().await,
            CompanionRevocationReason::Takeover => active.handle.on_takeover().await,
            other => {
                active.handle.term_fs().revoke(other).await;
                active.handle.close().await;
            }
        }
        let _ = self.event_tx.send(CompanionBridgeEvent::CompanionRevoked {
            request_id: active.request_id,
            reason: reason_str,
        });
    }

    /// Unconditionally revoke and tear down any pending or active export during process exit.
    pub(crate) async fn shutdown(&mut self) {
        if let Some(pending) = self.pending_activation.take() {
            pending.task.abort();
            let _ = pending.task.await;
        }
        while let Ok((_seq, outcome)) = self.activation_rx.try_recv() {
            if let Ok(completed) = outcome {
                completed.handle.toggle_off().await;
            }
        }
        if let Some(active) = self.active.take() {
            active.abort_aux_tasks();
            *active
                .trusted_overlay
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            active
                .handle
                .term_fs()
                .desktop()
                .set_trusted_overlay_window(None)
                .await;
            active.handle.toggle_off().await;
        }
    }
}

fn next_sliding_expiry_rfc3339(term_fs: &CompanionTermFs) -> String {
    let deadline =
        chrono::Utc::now() + chrono::Duration::from_std(term_fs.idle_timeout()).unwrap_or_default();
    deadline.to_rfc3339()
}

fn parse_revocation_reason(raw: Option<&str>) -> CompanionRevocationReason {
    match raw.map(str::trim).unwrap_or("client_toggle_off") {
        "screen_locked" | "screen_lock" => CompanionRevocationReason::ScreenLocked,
        "idle_timeout" => CompanionRevocationReason::IdleTimeout,
        "takeover" => CompanionRevocationReason::Takeover,
        "transport_disconnected" => CompanionRevocationReason::TransportDisconnected,
        "client_toggle_off" | "" => CompanionRevocationReason::ClientToggleOff,
        other => CompanionRevocationReason::ExplicitHostRevoke(other.to_string()),
    }
}

pub(crate) fn platform_factory_with_discovery_dirs(
    explicit_discovery_dirs: Vec<PathBuf>,
) -> PlatformFactory {
    Arc::new(move |overlay_connected, trusted_overlay, event_tx| {
        #[cfg(target_os = "macos")]
        let platform: Arc<dyn DesktopPlatform> = if overlay_connected {
            let sink: alan_service_manager::desktopfs::platform_macos::OverlaySyncSink =
                Arc::new(move |state: &OverlayState| {
                    event_tx
                        .send(CompanionBridgeEvent::CompanionOverlay {
                            request_id: None,
                            overlay: state.clone(),
                        })
                        .map_err(|_| {
                            alan_service_manager::desktopfs::DesktopBackendError::new(
                                alan_ap::ErrorCode::NoAccess,
                                "presence overlay host disconnected",
                            )
                        })
                });
            Arc::new(
                alan_service_manager::desktopfs::platform_macos::MacOsDesktopPlatform::with_overlay_host(
                    sink,
                    trusted_overlay,
                ),
            )
        } else {
            let _ = trusted_overlay;
            default_platform()
        };
        #[cfg(not(target_os = "macos"))]
        let platform: Arc<dyn DesktopPlatform> = {
            let _ = (overlay_connected, trusted_overlay, event_tx);
            default_platform()
        };
        let env_dirs =
            std::env::var_os(super::fileserver_desktop::ENV_DESKTOPFS_NSH_DISCOVERY_DIRS);
        let discovery_dirs = super::fileserver_desktop::parse_discovery_dirs(
            &explicit_discovery_dirs,
            env_dirs.as_deref(),
        );
        let nsh_bridge: Arc<dyn NshAgentBridge> = Arc::new(UnixNshAgentBridge::new(discovery_dirs));
        (platform, nsh_bridge)
    })
}

pub(crate) fn default_platform_factory() -> PlatformFactory {
    platform_factory_with_discovery_dirs(Vec::new())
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

/// Run the local Unix socket Owner Companion bridge (`alan remote companion-bridge`).
pub(crate) async fn run_local_bridge(
    runtime_dir: Option<PathBuf>,
    device_label: Option<String>,
) -> Result<()> {
    let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
    let default_label = device_label
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(alan_os_host::remote_iroh::default_device_label);
    let mut stdout = tokio::io::stdout();
    let stdin_rx = spawn_stdin_lines();
    run_local_bridge_loop(
        paths,
        default_label,
        stdin_rx,
        &mut stdout,
        default_platform_factory(),
    )
    .await
}

pub(crate) async fn run_local_bridge_loop<W: AsyncWrite + Unpin>(
    paths: HostEndpointPaths,
    default_device_label: String,
    mut cmd_rx: mpsc::UnboundedReceiver<String>,
    out: &mut W,
    platform_factory: PlatformFactory,
) -> Result<()> {
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let mut session = CompanionBridgeSession::with_platform_factory(
        CompanionExportTarget::Local {
            paths,
            default_device_label,
        },
        event_tx,
        platform_factory,
    );

    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .context("listen for SIGINT")?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("listen for SIGTERM")?;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("listen for SIGHUP")?;
    let mut poll_interval = tokio::time::interval(STREAM_EXIT_POLL_INTERVAL);

    loop {
        tokio::select! {
            biased;
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            _ = hangup.recv() => break,
            Some(event) = event_rx.recv() => {
                if write_bridge_event(out, &event).await.is_err() {
                    break;
                }
            }
            maybe_line = cmd_rx.recv() => {
                let Some(line) = maybe_line else {
                    break;
                };
                session.handle_line(&line).await;
            }
            _ = session.poll_pending_activation(), if session.has_pending_activation() => {}
            _ = poll_interval.tick(), if session.is_active() => {
                session.poll_active_exit().await;
            }
        }
    }

    session.shutdown().await;
    while let Ok(event) = event_rx.try_recv() {
        let _ = write_bridge_event(out, &event).await;
    }
    Ok(())
}

#[cfg(test)]
#[path = "companion_bridge_tests.rs"]
mod tests;
