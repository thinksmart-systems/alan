//! Serialize UI actions and foreground reads on the controller runtime.

use crate::controller::{AlanIosController, UiAction};
use crate::platform_ios::AppLifecycleEvent;
use crate::remote_client::TransportState;
use crate::views::{ActionCallback, MobileUiState};
use std::sync::Arc;

async fn run_pair_and_connect_with_progress(
    controller: &mut AlanIosController,
    raw_token: &str,
    on_state: &Arc<dyn Fn(MobileUiState) + Send + Sync>,
    disconnect_rx: &mut tokio::sync::watch::Receiver<u64>,
    pending_disconnects: &std::sync::atomic::AtomicUsize,
) {
    if pending_disconnects.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        return;
    }
    disconnect_rx.borrow_and_update();
    if pending_disconnects.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        return;
    }
    // A second tap can already be queued when the pairing worker becomes
    // a live machine. Never let that tap replace the newly attached peer.
    if controller.paired_host().is_some() {
        controller.finish_pairing_failure(&anyhow::anyhow!("Already paired. Use Add Machine."));
        on_state(controller.ui_state());
        return;
    }
    controller.begin_pairing("Pairing with host…");
    on_state(controller.ui_state());
    let pair_result = tokio::select! {
        biased;
        _ = disconnect_rx.changed() => return,
        res = controller.pair_with_raw_token(raw_token) => res,
    };
    match pair_result {
        Ok(paired) => {
            controller.begin_pairing(format!("Paired with {}. Connecting…", paired.host_label));
            on_state(controller.ui_state());
            tokio::select! {
                biased;
                _ = disconnect_rx.changed() => return,
                _ = controller.connect_or_reattach() => {}
            }
            on_state(controller.ui_state());
        }
        Err(err) => {
            controller.finish_pairing_failure(&err);
            on_state(controller.ui_state());
        }
    }
}

async fn handle_qr_scan_outcome(
    controller: &mut AlanIosController,
    outcome: std::result::Result<Option<String>, String>,
    on_state: &Arc<dyn Fn(MobileUiState) + Send + Sync>,
    disconnect_rx: &mut tokio::sync::watch::Receiver<u64>,
    pending_disconnects: &std::sync::atomic::AtomicUsize,
) {
    match outcome {
        Ok(Some(raw_token)) => {
            run_pair_and_connect_with_progress(
                controller,
                &raw_token,
                on_state,
                disconnect_rx,
                pending_disconnects,
            )
            .await;
        }
        Ok(None) => {}
        Err(err) => {
            controller.finish_pairing_failure(&anyhow::anyhow!(err));
            on_state(controller.ui_state());
        }
    }
}

/// Returns true only when transitioning out of `Connecting` into a clean `Connected`
/// state (no error banner) while the Host Settings sheet is open, so failed re-pairing
/// while already connected keeps Settings open and displays the error banner.
pub(crate) fn should_auto_dismiss_host_settings(
    was_connecting: bool,
    next_state: &MobileUiState,
    settings_open: bool,
) -> bool {
    was_connecting
        && settings_open
        && matches!(next_state.transport_state, TransportState::Connected { .. })
        && next_state.status_banner.is_none()
}

enum BridgeMsg {
    Action(UiAction),
    QrScanDone {
        scan_gen: u64,
        outcome: std::result::Result<Option<String>, String>,
    },
}

/// Spawn the background Tokio controller runtime wired to `AlanIosController`, returning
/// an action dispatcher callback that drives every UI action and publishes each resulting
/// [`MobileUiState`] through `on_state`.
pub fn spawn_controller_bridge(
    controller: AlanIosController,
    on_state: Arc<dyn Fn(MobileUiState) + Send + Sync>,
) -> ActionCallback {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BridgeMsg>();
    let (disconnect_tx, mut disconnect_rx) = tokio::sync::watch::channel(0u64);
    let (user_action_tx, mut user_action_rx) = tokio::sync::watch::channel(0u64);
    let pending_disconnects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pending_disconnects_cb = Arc::clone(&pending_disconnects);
    // A retired machine must not keep its own action channel open.
    let loop_tx = tx.downgrade();
    on_state(controller.ui_state());

    // Iroh endpoints can outlive any individual peer's controller.
    static RUNTIME: std::sync::OnceLock<Option<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    if let Some(rt) = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("alan-ios-controller")
            .enable_all()
            .build()
            .ok()
    }) {
        rt.spawn(async move {
                let mut controller = controller;
                let mut pairing_in_flight = false;
                let mut scan_gen: u64 = 0;
                let mut foreground_poll = tokio::time::interval(std::time::Duration::from_secs(3));
                foreground_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                foreground_poll.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        maybe_msg = rx.recv() => {
                            let Some(msg) = maybe_msg else {
                                break;
                            };
                            match msg {
                                BridgeMsg::Action(UiAction::CheckForUpdate) => {
                                    if let Some(url) = controller.begin_update_check() {
                                        on_state(controller.ui_state());
                                        let Some(done_tx) = loop_tx.upgrade() else { break };
                                        tokio::spawn(async move {
                                            let handle = tokio::spawn(async move {
                                                crate::ota_update::fetch_manifest(&url)
                                                    .await
                                                    .map_err(|err| err.to_string())
                                            });
                                            let outcome = match handle.await {
                                                Ok(result) => result,
                                                Err(join_err) => Err(format!(
                                                    "update check task failed: {join_err}"
                                                )),
                                            };
                                            let _ = done_tx.send(BridgeMsg::Action(
                                                UiAction::UpdateCheckCompleted(outcome),
                                            ));
                                        });
                                    } else {
                                        on_state(controller.ui_state());
                                    }
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::UpdateCheckCompleted(outcome)) => {
                                    let _ = controller.finish_update_check(outcome);
                                    on_state(controller.ui_state());
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::DisconnectHost) => {
                                    pending_disconnects.fetch_sub(
                                        1,
                                        std::sync::atomic::Ordering::SeqCst,
                                    );
                                    scan_gen = scan_gen.wrapping_add(1);
                                    pairing_in_flight = false;
                                    let next_state =
                                        controller.handle_action(UiAction::DisconnectHost).await;
                                    on_state(next_state);
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::PairViaQr) => {
                                    if pairing_in_flight
                                        || pending_disconnects
                                            .load(std::sync::atomic::Ordering::SeqCst)
                                            > 0
                                    {
                                        continue;
                                    }
                                    pairing_in_flight = true;
                                    let this_gen = scan_gen;
                                    let platform = controller.platform();
                                    let Some(done_tx) = loop_tx.upgrade() else { break };
                                    tokio::spawn(async move {
                                        let outcome = match tokio::task::spawn_blocking(move || {
                                            platform
                                                .scan_pairing_qr()
                                                .map_err(|err| err.to_string())
                                        })
                                        .await
                                        {
                                            Ok(res) => res,
                                            Err(join_err) => {
                                                Err(format!("QR scanner task failed: {join_err}"))
                                            }
                                        };
                                        let _ = done_tx.send(BridgeMsg::QrScanDone {
                                            scan_gen: this_gen,
                                            outcome,
                                        });
                                    });
                                    continue;
                                }
                                BridgeMsg::QrScanDone {
                                    scan_gen: done_gen,
                                    outcome,
                                } => {
                                    if done_gen != scan_gen
                                        || pending_disconnects
                                            .load(std::sync::atomic::Ordering::SeqCst)
                                            > 0
                                    {
                                        continue;
                                    }
                                    handle_qr_scan_outcome(
                                        &mut controller,
                                        outcome,
                                        &on_state,
                                        &mut disconnect_rx,
                                        &pending_disconnects,
                                    )
                                    .await;
                                    pairing_in_flight = false;
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::QrScanCompleted(outcome)) => {
                                    if pending_disconnects
                                        .load(std::sync::atomic::Ordering::SeqCst)
                                        > 0
                                    {
                                        continue;
                                    }
                                    handle_qr_scan_outcome(
                                        &mut controller,
                                        outcome,
                                        &on_state,
                                        &mut disconnect_rx,
                                        &pending_disconnects,
                                    )
                                    .await;
                                    pairing_in_flight = false;
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::PairWithToken(raw_token)) => {
                                    if pairing_in_flight {
                                        continue;
                                    }
                                    run_pair_and_connect_with_progress(
                                        &mut controller,
                                        &raw_token,
                                        &on_state,
                                        &mut disconnect_rx,
                                        &pending_disconnects,
                                    )
                                    .await;
                                    continue;
                                }
                                // Coalesce route changes with timer retries. Run all
                                // reconnects on the preemptible poll, never interrupt
                                // pairing, biometric decisions or owner writes.
                                BridgeMsg::Action(UiAction::NetworkChanged) => {
                                    if controller.network_changed() {
                                        foreground_poll.reset_immediately();
                                    }
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::Lifecycle(
                                    AppLifecycleEvent::WillEnterForeground
                                    | AppLifecycleEvent::DidBecomeActive,
                                )) => {
                                    if controller.resume_foreground() && controller.queue_reconnect() {
                                        foreground_poll.reset_immediately();
                                    }
                                    continue;
                                }
                                BridgeMsg::Action(UiAction::Refresh)
                                    if !controller.is_connected()
                                        && controller.paired_host().is_some() =>
                                {
                                    if controller.queue_reconnect() {
                                        foreground_poll.reset_immediately();
                                    }
                                    continue;
                                }
                                BridgeMsg::Action(other) => {
                                    if pending_disconnects
                                        .load(std::sync::atomic::Ordering::SeqCst)
                                        > 0
                                    {
                                        continue;
                                    }
                                    disconnect_rx.borrow_and_update();
                                    if pending_disconnects
                                        .load(std::sync::atomic::Ordering::SeqCst)
                                        > 0
                                    {
                                        continue;
                                    }
                                    // Show the local send before waiting for remote
                                    // receipts. Only the read can be preempted.
                                    let sent = matches!(other, UiAction::SubmitCapture | UiAction::SteerWorkstream { .. });
                                    if sent && controller.is_connected() {
                                        let mut progress = controller.ui_state();
                                        progress.status_banner = Some("Sending…".into());
                                        on_state(progress);
                                    }
                                    use crate::controller::history::{HistoryAction, HistoryPanel};
                                    if let UiAction::History(HistoryAction::Open | HistoryAction::Recent(_) | HistoryAction::Evidence(..) | HistoryAction::Confirm(_)) = &other {
                                        let mut progress = controller.ui_state();
                                        progress.history = if matches!(other, UiAction::History(HistoryAction::Open | HistoryAction::Recent(_) | HistoryAction::Evidence(..))) {
                                            HistoryPanel::Loading
                                        } else {
                                            HistoryPanel::Switching
                                        };
                                        on_state(progress);
                                    }
                                    let next_state = tokio::select! {
                                        biased;
                                        _ = disconnect_rx.changed() => continue,
                                        state = controller.handle_action(other) => state,
                                    };
                                    on_state(next_state);
                                    if sent {
                                        foreground_poll.reset_immediately();
                                    }
                                }
                            }
                        }
                        _ = foreground_poll.tick() => {
                            if !pairing_in_flight && controller.foreground_poll_due()
                                && pending_disconnects
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                    == 0
                            {
                                user_action_rx.borrow_and_update();
                                disconnect_rx.borrow_and_update();
                                if pending_disconnects
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                    > 0
                                {
                                    continue;
                                }
                                if !controller.is_connected() {
                                    controller.begin_pairing("Reconnecting…");
                                    on_state(controller.ui_state());
                                }
                                let poll_started = tokio::time::Instant::now();
                                let completed = tokio::select! {
                                    biased;
                                    _ = disconnect_rx.changed() => false,
                                    _ = user_action_rx.changed() => false,
                                    _ = controller.poll_refresh_once() => true,
                                };
                                if completed {
                                    on_state(controller.ui_state());
                                    if !controller.is_connected() && controller.foreground_poll_due() {
                                        foreground_poll.reset_immediately();
                                    } else if poll_started.elapsed() < std::time::Duration::from_secs(2)
                                        && controller.awaiting_recent_reply()
                                    {
                                        // Only the next tick changes. The regular three-second
                                        // interval resumes as soon as the receipt arrives.
                                        foreground_poll.reset_after(std::time::Duration::from_millis(750));
                                    }
                                }
                            }
                        }
                    }
                }
            });
    } else {
        tracing::error!("failed to build controller runtime");
    }

    Arc::new(move |action: UiAction| {
        if matches!(action, UiAction::DisconnectHost) {
            pending_disconnects_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            disconnect_tx.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        }
        user_action_tx.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        let _ = tx.send(BridgeMsg::Action(action));
    })
}
