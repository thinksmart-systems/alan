//! Shared JSONL stdin/stdout Owner Companion `/mnt/term` bridge for `Alan.app`.
//!
//! Used by both production transports so `apps/alan-gui` drives `/mnt/term` with zero
//! direct dependency on `alan-os-host` or `alan-service-manager`:
//! 1. Local Unix socket attachments (`alan remote companion-bridge --runtime-dir <dir>`), and
//! 2. Remote ADR-0072 Iroh QUIC attachments (`alan remote proxy <peer>` over the existing
//!    authenticated `alan/ap/1` connection).

use std::collections::HashMap;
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
use alan_service_manager::desktopfs::TrustedOverlayWindow;
use anyhow::{Context, Result};
use tokio::io::AsyncWrite;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[path = "companion_bridge_wire.rs"]
mod wire;

#[cfg(test)]
pub(crate) use wire::platform_factory_with_discovery_dirs;
pub(crate) use wire::{
    CompanionBridgeCommand, CompanionBridgeEvent, OverlayConfirmationGate, PlatformFactory,
    SharedTrustedOverlay, default_platform_factory, next_sliding_expiry_rfc3339,
    parse_revocation_reason, resolve_desktop_yield_command, spawn_desktop_watchers,
    spawn_stdin_lines, teardown_export_handle, write_bridge_event,
};

const STREAM_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(150);
const HOST_REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
const ACTIVATION_EXPORT_TIMEOUT: Duration = Duration::from_secs(15);
const ALLOW_APP_TIMEOUT: Duration = Duration::from_secs(12);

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
    allowlisted_apps: Arc<std::sync::Mutex<Vec<String>>>,
    trusted_overlay: SharedTrustedOverlay,
    overlay_gate: OverlayConfirmationGate,
    overlay_task: Option<JoinHandle<()>>,
    yields_task: JoinHandle<()>,
    revoked_task: JoinHandle<()>,
    refresh_task: Option<JoinHandle<()>>,
    allow_tasks: HashMap<String, JoinHandle<()>>,
    revoked_rx: oneshot::Receiver<CompanionRevocationReason>,
}

impl ActiveExport {
    fn abort_aux_tasks(&self) {
        if let Some(overlay_task) = self.overlay_task.as_ref() {
            overlay_task.abort();
        }
        self.yields_task.abort();
        self.revoked_task.abort();
        if let Some(refresh_task) = self.refresh_task.as_ref() {
            refresh_task.abort();
        }
        for task in self.allow_tasks.values() {
            task.abort();
        }
    }
}

pub(crate) struct CompletedActivation {
    request_id: Option<u64>,
    handle: CompanionExportHandle,
    allowlisted_apps: Vec<String>,
    trusted_overlay: SharedTrustedOverlay,
    overlay_gate: OverlayConfirmationGate,
    idle_timeout: Duration,
}

/// Result delivered across the cancel-safe activation channel (`recv_pending_activation`).
pub(crate) type PendingActivationDelivery = (u64, Result<CompletedActivation, String>);

struct PendingActivation {
    seq: u64,
    request_id: Option<u64>,
    had_previous: bool,
    term_fs: Arc<CompanionTermFs>,
    trusted_overlay: SharedTrustedOverlay,
    overlay_gate: OverlayConfirmationGate,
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
            allowlisted_apps: Arc::new(std::sync::Mutex::new(Vec::new())),
            trusted_overlay: Arc::new(std::sync::Mutex::new(None)),
            overlay_gate: OverlayConfirmationGate::new(),
            overlay_task: None,
            yields_task: tokio::spawn(async {}),
            revoked_task: tokio::spawn(async {}),
            refresh_task: None,
            allow_tasks: HashMap::new(),
            revoked_rx,
        });
    }

    #[cfg(test)]
    pub(crate) fn enqueue_completed_pending_for_test(
        &mut self,
        handle: CompanionExportHandle,
        request_id: Option<u64>,
    ) {
        self.next_activation_seq = self.next_activation_seq.saturating_add(1);
        let seq = self.next_activation_seq;
        let term_fs = Arc::clone(handle.term_fs());
        let trusted_overlay: SharedTrustedOverlay = Arc::new(std::sync::Mutex::new(None));
        let overlay_gate = OverlayConfirmationGate::new();
        let completed = CompletedActivation {
            request_id,
            handle,
            allowlisted_apps: Vec::new(),
            trusted_overlay: Arc::clone(&trusted_overlay),
            overlay_gate: overlay_gate.clone(),
            idle_timeout: Duration::from_secs(60),
        };
        let _ = self.activation_tx.send((seq, Ok(completed)));
        self.pending_activation = Some(PendingActivation {
            seq,
            request_id,
            had_previous: false,
            term_fs,
            trusted_overlay,
            overlay_gate,
            task: tokio::spawn(async {}),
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
                let next =
                    (owner_pid.is_some() || window_id.is_some()).then_some(TrustedOverlayWindow {
                        owner_pid,
                        window_id,
                    });
                let target = self
                    .active
                    .as_ref()
                    .map(|a| {
                        (
                            Arc::clone(&a.trusted_overlay),
                            Arc::clone(a.handle.term_fs()),
                        )
                    })
                    .or_else(|| {
                        self.pending_activation
                            .as_ref()
                            .map(|p| (Arc::clone(&p.trusted_overlay), Arc::clone(&p.term_fs)))
                    });
                if let Some((trusted_overlay, term_fs)) = target {
                    *trusted_overlay
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
                    term_fs.desktop().set_trusted_overlay_window(next).await;
                }
            }
            CompanionBridgeCommand::CompanionOverlayAck {
                request_id,
                generation,
                displayed,
                owner_pid,
                window_id,
            } => {
                let target = self
                    .active
                    .as_ref()
                    .filter(|a| request_id.is_none_or(|rid| a.request_id == Some(rid)))
                    .map(|a| {
                        (
                            a.overlay_gate.clone(),
                            Arc::clone(&a.trusted_overlay),
                            Arc::clone(a.handle.term_fs()),
                        )
                    })
                    .or_else(|| {
                        self.pending_activation
                            .as_ref()
                            .filter(|p| request_id.is_none_or(|rid| p.request_id == Some(rid)))
                            .map(|p| {
                                (
                                    p.overlay_gate.clone(),
                                    Arc::clone(&p.trusted_overlay),
                                    Arc::clone(&p.term_fs),
                                )
                            })
                    });
                if let Some((overlay_gate, trusted_overlay, term_fs)) = target {
                    if displayed && (owner_pid.is_some() || window_id.is_some()) {
                        let next = Some(TrustedOverlayWindow {
                            owner_pid,
                            window_id,
                        });
                        *trusted_overlay
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
                        term_fs.desktop().set_trusted_overlay_window(next).await;
                    }
                    overlay_gate.resolve(generation, displayed);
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
                // Run desktop app/window discovery inside a cancellable background task so a
                // stalled native discovery subprocess never blocks Takeover, screen-lock, or
                // toggle-off revocation on the command loop.
                active.allow_tasks.retain(|_, task| !task.is_finished());
                let key = app_id.trim().to_ascii_lowercase();
                if let Some(prev) = active.allow_tasks.remove(&key) {
                    prev.abort();
                }
                let term_fs = Arc::clone(active.handle.term_fs());
                let allowlisted = Arc::clone(&active.allowlisted_apps);
                let event_tx = self.event_tx.clone();
                let request_id = active.request_id;
                let task = tokio::spawn(async move {
                    match tokio::time::timeout(ALLOW_APP_TIMEOUT, term_fs.allow_app(&app_id)).await
                    {
                        Ok(Ok(normalized)) => {
                            if term_fs.is_revoked_or_expired() {
                                return;
                            }
                            let updated = {
                                let mut list = allowlisted
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if !list
                                    .iter()
                                    .any(|existing| existing.eq_ignore_ascii_case(&normalized))
                                {
                                    list.push(normalized);
                                    list.sort();
                                }
                                list.clone()
                            };
                            let _ = event_tx.send(CompanionBridgeEvent::CompanionAllowlist {
                                request_id,
                                allowlisted_apps: updated,
                            });
                        }
                        Ok(Err(code)) => {
                            if !term_fs.is_revoked_or_expired() {
                                let _ = event_tx.send(CompanionBridgeEvent::CompanionError {
                                    request_id,
                                    reason: format!(
                                        "cannot allow app `{app_id}` over /mnt/term ({code:?})"
                                    ),
                                });
                            }
                        }
                        Err(_) => {
                            if !term_fs.is_revoked_or_expired() {
                                let _ = event_tx.send(CompanionBridgeEvent::CompanionError {
                                    request_id,
                                    reason: format!(
                                        "allowing app `{app_id}` timed out after {}s waiting for desktop discovery",
                                        ALLOW_APP_TIMEOUT.as_secs()
                                    ),
                                });
                            }
                        }
                    }
                });
                active.allow_tasks.insert(key, task);
            }
            CompanionBridgeCommand::CompanionDisallowApp { app_id } => {
                let Some(active) = self.active.as_mut() else {
                    return;
                };
                let key = app_id.trim().to_ascii_lowercase();
                if let Some(pending) = active.allow_tasks.remove(&key) {
                    pending.abort();
                    let _ = pending.await;
                }
                let request_id = active.request_id;
                let _ = active.handle.term_fs().disallow_app(&app_id).await;
                let updated = {
                    let mut list = active
                        .allowlisted_apps
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    list.retain(|existing| !existing.eq_ignore_ascii_case(&app_id));
                    list.clone()
                };
                let _ = self
                    .event_tx
                    .send(CompanionBridgeEvent::CompanionAllowlist {
                        request_id,
                        allowlisted_apps: updated,
                    });
            }
            CompanionBridgeCommand::CompanionSetSelection {
                clipboard_text,
                active_selection,
                source_app,
                source_window_title,
            } => {
                let target_fs = self
                    .active
                    .as_ref()
                    .map(|a| a.handle.term_fs())
                    .or_else(|| self.pending_activation.as_ref().map(|p| &p.term_fs));
                if let Some(term_fs) = target_fs {
                    term_fs.set_selection(CompanionSelectionSnapshot::new(
                        clipboard_text,
                        active_selection,
                        source_app,
                        source_window_title,
                    ));
                }
            }
            CompanionBridgeCommand::CompanionApproveYield { yield_id } => {
                resolve_desktop_yield_command(
                    self.active.as_ref().map(|a| &a.handle),
                    self.active.as_ref().and_then(|a| a.request_id),
                    yield_id,
                    true,
                    &self.event_tx,
                )
                .await;
            }
            CompanionBridgeCommand::CompanionDenyYield { yield_id } => {
                resolve_desktop_yield_command(
                    self.active.as_ref().map(|a| &a.handle),
                    self.active.as_ref().and_then(|a| a.request_id),
                    yield_id,
                    false,
                    &self.event_tx,
                )
                .await;
            }
            CompanionBridgeCommand::CompanionReleaseTakeover => {
                let Some(active) = self.active.as_ref() else {
                    let _ = self.event_tx.send(CompanionBridgeEvent::CompanionError {
                        request_id: None,
                        reason: "companion mode is not active".into(),
                    });
                    return;
                };
                active.handle.term_fs().desktop().release_takeover().await;
                let _ = self
                    .event_tx
                    .send(CompanionBridgeEvent::CompanionTakeoverReleased {
                        request_id: active.request_id,
                    });
            }
            CompanionBridgeCommand::CompanionRevoke { reason } => {
                let parsed = parse_revocation_reason(reason.as_deref());
                self.revoke_current(parsed).await;
            }
        }
    }

    async fn cancel_and_drain_pending_activation(
        &mut self,
        reason: CompanionRevocationReason,
    ) -> Option<Option<u64>> {
        let cancelled_request_id = if let Some(pending) = self.pending_activation.take() {
            pending.overlay_gate.cancel_all();
            pending.task.abort();
            let _ = pending.task.await;
            Some(pending.request_id)
        } else {
            None
        };
        while let Ok((_seq, outcome)) = self.activation_rx.try_recv() {
            if let Ok(completed) = outcome {
                completed.overlay_gate.cancel_all();
                teardown_export_handle(
                    completed.handle,
                    &completed.trusted_overlay,
                    reason.clone(),
                )
                .await;
            }
        }
        cancelled_request_id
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
        let overlay_gate = OverlayConfirmationGate::new();
        let (platform, nsh_bridge) = (self.platform_factory)(
            request_id,
            overlay_connected,
            Arc::clone(&trusted_overlay),
            overlay_gate.clone(),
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

        // Cancel & drain any in-flight activation and tear down any previous export cleanly before
        // starting the replacement export asynchronously so `listener.accept()`, revocation,
        // and shutdown remain responsive while awaiting host acknowledgement.
        let _ = self
            .cancel_and_drain_pending_activation(CompanionRevocationReason::ClientToggleOff)
            .await;
        let had_previous = if let Some(prev) = self.active.take() {
            prev.overlay_gate.cancel_all();
            prev.abort_aux_tasks();
            teardown_export_handle(
                prev.handle,
                &prev.trusted_overlay,
                CompanionRevocationReason::ClientToggleOff,
            )
            .await;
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
        let export_fs = Arc::clone(&term_fs);
        let export_trusted_overlay = Arc::clone(&trusted_overlay);
        let export_overlay_gate = overlay_gate.clone();
        let task = tokio::spawn(async move {
            let exported = tokio::time::timeout(
                ACTIVATION_EXPORT_TIMEOUT,
                target.export(export_fs, device_label),
            )
            .await;
            let outcome = match exported {
                Ok(Ok(handle)) => Ok(CompletedActivation {
                    request_id,
                    handle,
                    allowlisted_apps: effective_apps,
                    trusted_overlay: export_trusted_overlay,
                    overlay_gate: export_overlay_gate,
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
            term_fs,
            trusted_overlay,
            overlay_gate,
            task,
        });
    }

    /// Cancel-safe receive arm for an in-flight asynchronous Companion activation.
    ///
    /// Awaiting ONLY `self.activation_rx.recv()` inside `tokio::select!` ensures no completed
    /// activation handle or async teardown is ever dropped mid-await if another select arm wins.
    pub(crate) async fn recv_pending_activation(&mut self) -> Option<PendingActivationDelivery> {
        self.activation_rx.recv().await
    }

    /// Process a delivered activation result in a non-cancellable `select!` arm body.
    pub(crate) async fn finish_pending_activation(&mut self, delivery: PendingActivationDelivery) {
        let (seq, outcome) = delivery;
        let is_current = self
            .pending_activation
            .as_ref()
            .is_some_and(|pending| pending.seq == seq);
        if !is_current {
            if let Ok(completed) = outcome {
                completed.overlay_gate.cancel_all();
                teardown_export_handle(
                    completed.handle,
                    &completed.trusted_overlay,
                    CompanionRevocationReason::ClientToggleOff,
                )
                .await;
            }
            return;
        }
        let Some(pending) = self.pending_activation.take() else {
            if let Ok(completed) = outcome {
                completed.overlay_gate.cancel_all();
                teardown_export_handle(
                    completed.handle,
                    &completed.trusted_overlay,
                    CompanionRevocationReason::ClientToggleOff,
                )
                .await;
            }
            return;
        };
        match outcome {
            Ok(completed) => {
                let request_id = completed.request_id;
                let (overlay_task, yields_task) = spawn_desktop_watchers(
                    &completed.handle,
                    request_id,
                    completed.overlay_gate.is_sink_attached(),
                    &self.event_tx,
                );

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
                    allowlisted_apps: Arc::new(std::sync::Mutex::new(completed.allowlisted_apps)),
                    trusted_overlay: completed.trusted_overlay,
                    overlay_gate: completed.overlay_gate,
                    overlay_task,
                    yields_task,
                    revoked_task,
                    refresh_task: None,
                    allow_tasks: HashMap::new(),
                    revoked_rx,
                });
            }
            Err(reason) => {
                pending.overlay_gate.cancel_all();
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
        let reason_str = reason.to_string();
        let cancelled_pending = self
            .cancel_and_drain_pending_activation(reason.clone())
            .await;
        let Some(active) = self.active.take() else {
            if let Some(request_id) = cancelled_pending {
                let _ = self.event_tx.send(CompanionBridgeEvent::CompanionRevoked {
                    request_id,
                    reason: reason_str,
                });
            }
            return;
        };
        active.overlay_gate.cancel_all();
        active.abort_aux_tasks();
        teardown_export_handle(active.handle, &active.trusted_overlay, reason).await;
        let _ = self.event_tx.send(CompanionBridgeEvent::CompanionRevoked {
            request_id: active.request_id,
            reason: reason_str,
        });
    }

    /// Unconditionally revoke and tear down any pending or active export during process exit.
    pub(crate) async fn shutdown(&mut self) {
        let _ = self
            .cancel_and_drain_pending_activation(CompanionRevocationReason::ClientToggleOff)
            .await;
        if let Some(active) = self.active.take() {
            active.overlay_gate.cancel_all();
            active.abort_aux_tasks();
            teardown_export_handle(
                active.handle,
                &active.trusted_overlay,
                CompanionRevocationReason::ClientToggleOff,
            )
            .await;
        }
    }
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
            Some(delivery) = session.recv_pending_activation(), if session.has_pending_activation() => {
                session.finish_pending_activation(delivery).await;
            }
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

#[cfg(test)]
#[path = "companion_bridge_yield_tests.rs"]
mod yield_tests;
