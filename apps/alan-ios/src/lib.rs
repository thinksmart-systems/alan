//! `alan-ios`: Pure-Rust native `nsh` iOS 26 Liquid Glass HITE companion for Alan Anywhere (ADR-0072 M3).
//!
//! Operates strictly over remote `aP` (`alan/ap/1` over Iroh QUIC) with all iOS
//! system hooks isolated in [`platform_ios`].

pub mod ap_model;
pub mod chrome;
pub mod controller;
pub mod ota_update;
pub mod platform_ios;
pub mod remote_client;
pub mod sheets;
pub mod theme;
pub mod views;

#[cfg(test)]
mod hig_tests;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::mobile::tab_bar as native_tab_bar_element;
use nsh_core::prelude::*;

use crate::controller::{AlanIosController, MobileTab, UiAction};
use crate::platform_ios::{AppLifecycleEvent, PlatformIos, default_paired_host_path};
#[cfg(not(target_os = "ios"))]
use crate::platform_ios::{default_device_key_path, load_or_create_persisted_device_key};
use crate::remote_client::IrohApConnector;
use crate::sheets::{
    ActiveSheet, diff_evidence_sheet, host_connection_section, host_settings_sheet_with_slots,
    host_update_and_disconnect_section, workstream_detail_body, workstream_detail_sheet_with_body,
};
use crate::theme::ThemePalette;
#[cfg(not(target_os = "ios"))]
use crate::views::fallback_tab_bar;
use crate::views::{
    ActionCallback, MobileUiState, capture_view, effective_safe_area_insets, floating_top_chrome,
    index_to_tab, native_tab_bar_items, tab_to_index, workstreams_view, yields_view,
};

/// iOS bundle identifier for the Alan Anywhere companion app.
pub const APP_ID: &str = "systems.thinksmart.alan.ios";

static ACTIVE_DISPATCHER: OnceLock<Mutex<Option<ActionCallback>>> = OnceLock::new();

fn active_dispatcher_slot() -> &'static Mutex<Option<ActionCallback>> {
    ACTIVE_DISPATCHER.get_or_init(|| Mutex::new(None))
}

/// Register the active app-wide action dispatcher so native iOS lifecycle and APNs
/// delegate callbacks forward directly into the live [`AlanIosController`] loop.
pub fn register_app_dispatcher(cb: ActionCallback) {
    let mut guard = active_dispatcher_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(cb);
}

/// Forward a native foreground/background lifecycle event to the running controller.
pub fn dispatch_lifecycle_event(event: AppLifecycleEvent) {
    let cb = active_dispatcher_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(dispatch) = cb {
        dispatch(UiAction::Lifecycle(event));
    }
}

/// Forward a native APNs notification tap (`userInfo` JSON) to the running controller.
pub fn dispatch_wake_notification(raw_user_info_json: String) {
    let cb = active_dispatcher_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(dispatch) = cb {
        dispatch(UiAction::WakeNotification(raw_user_info_json));
    }
}

/// C-ABI entrypoint invoked by iOS `UIApplicationDelegate` on foreground (`1`) / background (`0`).
#[unsafe(no_mangle)]
pub extern "C" fn alan_ios_on_lifecycle(event_code: u8) {
    let event = match event_code {
        0 => AppLifecycleEvent::DidEnterBackground,
        _ => AppLifecycleEvent::WillEnterForeground,
    };
    dispatch_lifecycle_event(event);
}

/// C-ABI entrypoint invoked by iOS `UNUserNotificationCenterDelegate` with `userInfo` UTF-8 JSON.
///
/// # Safety
/// `json_ptr` must be a valid NUL-terminated UTF-8 C string pointer (or null, which is ignored).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alan_ios_on_notification_tap(json_ptr: *const std::ffi::c_char) {
    if json_ptr.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `json_ptr` is a valid NUL-terminated C string.
    if let Ok(raw) = unsafe { std::ffi::CStr::from_ptr(json_ptr) }.to_str() {
        dispatch_wake_notification(raw.to_owned());
    }
}

/// C-ABI entrypoint invoked by iOS `UIApplicationDelegate`
/// `didRegisterForRemoteNotificationsWithDeviceToken` with the raw APNs device token bytes.
///
/// # Safety
/// When `ptr` is non-null, `ptr` must point to `len` valid readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alan_ios_on_apns_token_registered(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: Caller guarantees `ptr` points to `len` valid readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let _ = crate::platform_ios::record_registered_apns_token(bytes);
}

/// C-ABI entrypoint invoked by iOS `SFSpeechRecognizer` / voice capture delegate with a UTF-8 transcript.
///
/// # Safety
/// `text_ptr` must be a valid NUL-terminated UTF-8 C string pointer (or null, which is ignored).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alan_ios_on_voice_transcript(text_ptr: *const std::ffi::c_char) {
    if text_ptr.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `text_ptr` is a valid NUL-terminated C string.
    if let Ok(raw) = unsafe { std::ffi::CStr::from_ptr(text_ptr) }.to_str() {
        crate::platform_ios::record_voice_transcript(raw.to_owned());
        let cb = active_dispatcher_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(dispatch) = cb {
            dispatch(UiAction::CaptureVoice);
        }
    }
}

fn build_default_platform() -> Arc<dyn PlatformIos> {
    #[cfg(target_os = "ios")]
    {
        Arc::new(crate::platform_ios::IosPlatformAdapter::new())
    }
    #[cfg(not(target_os = "ios"))]
    {
        let key =
            load_or_create_persisted_device_key(&default_device_key_path()).unwrap_or([0xA1; 32]);
        Arc::new(crate::platform_ios::HostStubPlatform::new(key))
    }
}

/// Spawn the background Tokio controller runtime wired to `AlanIosController`, returning
/// an action dispatcher callback that drives every UI action and publishes each resulting
/// [`MobileUiState`] through `on_state`.
pub fn spawn_controller_bridge(
    controller: AlanIosController,
    on_state: Arc<dyn Fn(MobileUiState) + Send + Sync>,
) -> ActionCallback {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
    let loop_tx = tx.clone();
    on_state(controller.ui_state());

    let _ = std::thread::Builder::new()
        .name("alan-ios-controller".to_string())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                tracing::error!("failed to build tokio runtime for AlanIosController");
                return;
            };
            rt.block_on(async move {
                let mut controller = controller;
                let mut foreground_poll = tokio::time::interval(std::time::Duration::from_secs(3));
                foreground_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                foreground_poll.tick().await;
                loop {
                    tokio::select! {
                        maybe_action = rx.recv() => {
                            let Some(action) = maybe_action else {
                                break;
                            };
                            if matches!(action, UiAction::CheckForUpdate) {
                                if let Some(url) = controller.begin_update_check() {
                                    on_state(controller.ui_state());
                                    let done_tx = loop_tx.clone();
                                    tokio::spawn(async move {
                                        let outcome = crate::ota_update::fetch_manifest(&url)
                                            .await
                                            .map_err(|err| err.to_string());
                                        let _ = done_tx.send(UiAction::UpdateCheckCompleted(outcome));
                                    });
                                }
                                continue;
                            }
                            let next_state = controller.handle_action(action).await;
                            on_state(next_state);
                        }
                        _ = foreground_poll.tick() => {
                            if controller.is_connected() {
                                let next_state = controller.handle_action(UiAction::Refresh).await;
                                on_state(next_state);
                            }
                        }
                    }
                }
            });
        });

    Arc::new(move |action: UiAction| {
        let _ = tx.send(action);
    })
}

/// Root `nsh` component for the iOS 26 Liquid Glass mobile companion shell,
/// wired directly to [`AlanIosController`] with fine-grained reactive slices.
#[component]
pub fn AlanIosApp() -> impl IntoElement {
    let controller = AlanIosController::new(
        build_default_platform(),
        Arc::new(IrohApConnector::default()),
        "Alan iOS",
        None,
    )
    .with_paired_host_storage(default_paired_host_path());
    let has_paired_host = controller.paired_host().is_some();
    let ui_state = signal(controller.ui_state());
    let active_sheet = signal(ActiveSheet::None);
    let scroll_ref = element_ref();

    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |next_state| {
            let _ = state_tx.send(next_state);
        }),
    );
    drop(spawn(async move {
        while let Some(next_state) = state_rx.recv().await {
            let _ = ui_state.try_set(next_state);
        }
    }));
    register_app_dispatcher(Arc::clone(&dispatch));
    if has_paired_host {
        dispatch(UiAction::Refresh);
    }

    // Fine-grained reactive slices so typing in Capture/Sheets or polling never rebuilds the whole tree.
    let active_tab_memo = computed(move || ui_state.with(|s| s.active_tab));
    let pending_yield_count_memo = computed(move || ui_state.with(|s| s.snapshot.yields.len()));
    let chrome_memo = computed(move || {
        ui_state.with(|s| {
            (
                s.host_label.clone(),
                s.transport_state.clone(),
                s.update_status.clone(),
                s.status_banner.clone(),
                s.installed_version.clone(),
            )
        })
    });
    let yields_memo = computed(move || {
        ui_state.with(|s| {
            let running_count = if s.snapshot.yields.is_empty() {
                s.snapshot
                    .workstreams
                    .iter()
                    .filter(|w| w.activity == crate::ap_model::WorkstreamActivity::Running)
                    .count()
            } else {
                0
            };
            (
                s.snapshot.yields.clone(),
                running_count,
                s.host_label.clone(),
                s.focused_yield_id.clone(),
            )
        })
    });
    let workstreams_memo = computed(move || ui_state.with(|s| s.snapshot.workstreams.clone()));
    let capture_targets_memo = computed(move || {
        ui_state.with(|s| {
            (
                s.snapshot.capture_targets.clone(),
                s.selected_capture_agent.clone(),
            )
        })
    });

    let open_host_sheet: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        active_sheet.set(ActiveSheet::HostSettings);
    });
    let close_sheet: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        active_sheet.set(ActiveSheet::None);
    });
    let open_diff_sheet: Arc<dyn Fn(String, String) + Send + Sync> =
        Arc::new(move |agent_path, request_id| {
            active_sheet.set(ActiveSheet::DiffEvidence {
                agent_path,
                request_id,
            });
        });
    let open_workstream_sheet: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |agent_path| {
        active_sheet.set(ActiveSheet::WorkstreamDetail { agent_path });
    });

    let header_cb = Arc::clone(&dispatch);
    let header_open_host = Arc::clone(&open_host_sheet);
    let yields_cb = Arc::clone(&dispatch);
    let yields_open_diff = Arc::clone(&open_diff_sheet);
    let yields_open_host = Arc::clone(&open_host_sheet);
    let ws_open_sheet = Arc::clone(&open_workstream_sheet);
    let capture_cb = Arc::clone(&dispatch);
    let tab_cb = Arc::clone(&dispatch);
    let fallback_tab_cb = Arc::clone(&dispatch);
    let sheet_cb = Arc::clone(&dispatch);
    let sheet_close = Arc::clone(&close_sheet);

    let scroll_for_header = scroll_ref;
    let scroll_for_capture = scroll_ref;

    let body_content = each(
        move || vec![active_tab_memo.get()],
        |tab| *tab,
        move |tab_sig, _| {
            let tab = tab_sig.get();
            match tab {
                MobileTab::Yields => {
                    let cb = Arc::clone(&yields_cb);
                    let open_diff = Arc::clone(&yields_open_diff);
                    let open_host = Arc::clone(&yields_open_host);
                    let rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    each(
                        move || {
                            let val = (yields_memo.get(), safe_area());
                            let r = rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, ((yields, running_count, host_label, focused), reported)) =
                                entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let drafts = ui_state.with_untracked(|s| s.yield_drafts.clone());
                            yields_view(
                                &yields,
                                running_count,
                                &host_label,
                                focused.as_deref(),
                                &drafts,
                                insets,
                                Arc::clone(&open_diff),
                                Arc::clone(&open_host),
                                &cb,
                            )
                        },
                    )
                }
                MobileTab::Workstreams => {
                    let open_ws = Arc::clone(&ws_open_sheet);
                    let rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    each(
                        move || {
                            let val = (workstreams_memo.get(), safe_area());
                            let r = rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, (workstreams, reported)) = entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            workstreams_view(&workstreams, insets, Arc::clone(&open_ws))
                        },
                    )
                }
                MobileTab::Capture => {
                    let cb = Arc::clone(&capture_cb);
                    let capture_scroll = scroll_for_capture;
                    let rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    each(
                        move || {
                            let val = (capture_targets_memo.get(), safe_area());
                            let r = rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, ((targets, selected), reported)) = entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            capture_view(
                                &targets,
                                selected.as_deref(),
                                move || ui_state.with(|s| s.capture_draft.clone()),
                                insets,
                                Some(capture_scroll),
                                &cb,
                            )
                        },
                    )
                }
            }
        },
    );

    let native_tab_bar = native_tab_bar_element()
        .items(move || native_tab_bar_items(pending_yield_count_memo.get()))
        .selected_index(move || tab_to_index(active_tab_memo.get()))
        .on_change(move |index: &u32| {
            haptic(Haptic::Selection);
            tab_cb(UiAction::SelectTab(index_to_tab(*index)));
        });

    let active_sheet_overlay = each(
        move || {
            let current = active_sheet.get();
            if current == ActiveSheet::None {
                Vec::new()
            } else {
                vec![current]
            }
        },
        |sheet| sheet.clone(),
        move |sheet_sig, _| {
            let sheet = sheet_sig.get();
            let insets = effective_safe_area_insets(safe_area(), cfg!(target_os = "ios"));
            match sheet {
                ActiveSheet::None => view().hidden().into_element(),
                ActiveSheet::HostSettings => {
                    let cb = Arc::clone(&sheet_cb);
                    let close = Arc::clone(&sheet_close);
                    let conn_rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let conn_slot = each(
                        move || {
                            let val = chrome_memo.get();
                            let r = conn_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, (host_label, transport, _, banner, _)) = entry.get();
                            host_connection_section(&host_label, &transport, banner.as_deref())
                        },
                    );
                    let ota_rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let ota_cb = Arc::clone(&cb);
                    let ota_close = Arc::clone(&close);
                    let update_slot = each(
                        move || {
                            let val = chrome_memo.get();
                            let r = ota_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, (host_label, _, update_status, _, installed_ver)) = entry.get();
                            host_update_and_disconnect_section(
                                &host_label,
                                &update_status,
                                &installed_ver,
                                &ota_cb,
                                Arc::clone(&ota_close),
                            )
                        },
                    );
                    host_settings_sheet_with_slots(
                        conn_slot,
                        update_slot,
                        move || ui_state.with(|s| s.pairing_token_draft.clone()),
                        Arc::new(move || {
                            ui_state.with_untracked(|s| s.pairing_token_draft.clone())
                        }),
                        insets,
                        &cb,
                        close,
                    )
                    .into_element()
                }
                ActiveSheet::DiffEvidence {
                    agent_path,
                    request_id,
                } => {
                    let maybe_card = ui_state.with_untracked(|s| {
                        s.snapshot
                            .yields
                            .iter()
                            .find(|c| c.agent_path == agent_path && c.id == request_id)
                            .cloned()
                    });
                    if let Some(card) = maybe_card {
                        diff_evidence_sheet(&card, insets, &sheet_cb, Arc::clone(&sheet_close))
                            .into_element()
                    } else {
                        view().hidden().into_element()
                    }
                }
                ActiveSheet::WorkstreamDetail { agent_path } => {
                    let lookup_path = agent_path.clone();
                    let guidance_path = agent_path.clone();
                    let read_guidance_path = agent_path.clone();
                    let ws_cb = Arc::clone(&sheet_cb);
                    let ws_close = Arc::clone(&sheet_close);
                    let ws_rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let body_slot = each(
                        move || {
                            let maybe_ws = workstreams_memo
                                .get()
                                .into_iter()
                                .find(|w| w.agent_path == lookup_path);
                            let r = ws_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            maybe_ws.into_iter().map(|ws| (r, ws)).collect::<Vec<_>>()
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, ws) = entry.get();
                            workstream_detail_body(&ws, insets, &ws_cb, Arc::clone(&ws_close))
                        },
                    );
                    workstream_detail_sheet_with_body(
                        body_slot,
                        agent_path,
                        move || {
                            ui_state.with(|s| {
                                s.guidance_drafts
                                    .get(&guidance_path)
                                    .cloned()
                                    .unwrap_or_default()
                            })
                        },
                        Arc::new(move || {
                            ui_state.with_untracked(|s| {
                                s.guidance_drafts
                                    .get(&read_guidance_path)
                                    .cloned()
                                    .unwrap_or_default()
                            })
                        }),
                        insets,
                        &sheet_cb,
                        Arc::clone(&sheet_close),
                    )
                    .into_element()
                }
            }
        },
    );

    let root = view()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(ThemePalette::BG_CANVAS)
        // Full-bleed scroll underneath floating top & bottom Liquid Glass chrome.
        .child(
            scroll()
                .element_ref(&scroll_ref)
                .flex_1()
                .w_full()
                .child(body_content),
        )
        // Compact floating ~44pt Liquid Glass top chrome.
        .child({
            let chrome_rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            each(
                move || {
                    let val = (chrome_memo.get(), safe_area());
                    let r = chrome_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    vec![(r, val)]
                },
                |(r, _)| *r,
                move |entry, _| {
                    let (_, ((host_label, transport, update, banner, _), reported)) = entry.get();
                    let insets = effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                    floating_top_chrome(
                        &host_label,
                        &transport,
                        &update,
                        banner.as_deref(),
                        insets,
                        Some(scroll_for_header),
                        Arc::clone(&header_open_host),
                        &header_cb,
                    )
                },
            )
        })
        // Native iOS 26 Liquid Glass UITabBar (renders natively on iOS; hidden on desktop).
        .child(native_tab_bar)
        // Native detent sheet overlay.
        .child(active_sheet_overlay);

    // Desktop / macOS preview fallback tab bar (native UITabBar is hidden on non-iOS).
    #[cfg(not(target_os = "ios"))]
    let root = root.child({
        let tab_rev = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        each(
            move || {
                let val = (
                    active_tab_memo.get(),
                    pending_yield_count_memo.get(),
                    safe_area(),
                );
                let r = tab_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                vec![(r, val)]
            },
            |(r, _)| *r,
            move |entry, _| {
                let (_, (active, pending, reported)) = entry.get();
                let insets = effective_safe_area_insets(reported, false);
                fallback_tab_bar(active, pending, insets, &fallback_tab_cb)
            },
        )
    });
    #[cfg(target_os = "ios")]
    {
        let _ = fallback_tab_cb;
    }

    root
}
