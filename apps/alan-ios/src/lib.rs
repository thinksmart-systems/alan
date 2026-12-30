//! `alan-ios`: Pure-Rust native `nsh` Two-Layer Apple HIG × Authentic Alan Liquid Glass
//! companion for Alan Anywhere (ADR-0072 M3).
//!
//! Operates strictly over remote `aP` (`alan/ap/1` over Iroh QUIC) with all iOS
//! system hooks isolated in [`platform_ios`].

pub mod ap_model;
pub mod chrome;
pub mod controller;
pub mod history;
pub mod mascot;
pub mod ota_update;
pub mod platform_ios;
pub mod remote_client;
pub mod sheets;
pub mod theme;
pub mod views;

#[cfg(test)]
mod hardening_tests;
#[cfg(test)]
mod hig_tests;
#[cfg(test)]
mod home_identity_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(any(target_os = "ios", test))]
use nsh_core::platform::NetworkKind;
use nsh_core::prelude::*;

use crate::ap_model::{TitleSource, WorkstreamActivity, WorkstreamSummary};
use crate::controller::{MobileRoute, UiAction};
use crate::platform_ios::{AppLifecycleEvent, PlatformIos, default_paired_host_path};
#[cfg(not(target_os = "ios"))]
use crate::platform_ios::{default_device_key_path, load_or_create_persisted_device_key};
use crate::remote_client::{IrohApConnector, TransportState};
use crate::sheets::{
    ActiveSheet, diff_evidence_sheet, host_settings_sheet_with_slots,
    host_update_and_disconnect_section, manual_token_section, pairing_actions_section,
    workstream_actions_sheet,
};
use crate::theme::ThemePalette;
use crate::views::{
    ActionCallback, MobileUiState, detail_top_chrome, detail_with_evidence,
    effective_safe_area_insets, home_list_view, home_quick_dispatch_dock, home_top_chrome,
    select_blocking_yield, workstream_detail_bottom_dock,
};

/// iOS bundle identifier for the Alan Anywhere companion app.
pub const APP_ID: &str = "systems.thinksmart.alan.ios";

static ACTIVE_DISPATCHER: OnceLock<Mutex<Option<ActionCallback>>> = OnceLock::new();

fn active_dispatcher_slot() -> &'static Mutex<Option<ActionCallback>> {
    ACTIVE_DISPATCHER.get_or_init(|| Mutex::new(None))
}

/// Register the active app-wide action dispatcher so native iOS lifecycle and APNs
/// delegate callbacks forward directly into the live [`controller::AlanIosController`] loop.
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

mod bridge;
mod machines;

// Switching peers closes the sheet on selection change. A reconnect on
// the current peer must never dismiss another machine’s pairing form.
fn idle_settings(sheet: ActiveSheet, manual: bool, state: &MobileUiState) -> bool {
    sheet == ActiveSheet::HostSettings
        && !state.pairing_in_progress
        && !manual
        && state.pairing_token_draft.is_empty()
}
use bridge::should_auto_dismiss_host_settings;
pub use bridge::spawn_controller_bridge;

fn fallback_workstream_summary(agent_path: &str) -> WorkstreamSummary {
    let pid = agent_path
        .strip_prefix("/agent/")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let (title_source, title) = if agent_path == "/agent/root" {
        (TitleSource::Root, "Alan".to_owned())
    } else {
        TitleSource::unnamed(pid)
    };
    WorkstreamSummary {
        pid,
        agent_path: agent_path.to_string(),
        title,
        title_source,
        no_model: false,
        activity: WorkstreamActivity::Idle,
        external_progress: None,
        delegation: None,
        continuity: None,
        pending_yield_count: 0,
        new_output_delta: String::new(),
        stream_offset: 0,
    }
}

// NSH starts at Unknown before its first NWPathMonitor callback. Keep the
// previous route through transient Unknown samples, including a known outage.
#[cfg(any(target_os = "ios", test))]
fn network_route_changed(previous: &std::cell::Cell<NetworkKind>, current: NetworkKind) -> bool {
    if current == NetworkKind::Unknown {
        return false;
    }
    let old = previous.replace(current);
    old != NetworkKind::Unknown && current != NetworkKind::None && current != old
}

#[test]
fn network_changes_only_signal_a_new_or_restored_route() {
    use nsh_core::platform::NetworkKind::{Cellular, None, Unknown, Wifi};

    let previous = std::cell::Cell::new(Unknown);
    let changed = |kind| network_route_changed(&previous, kind);
    assert!(!changed(Unknown));
    assert!(!changed(Wifi));
    assert!(!changed(Wifi));
    assert!(!changed(Unknown));
    assert!(changed(Cellular));
    assert!(!changed(Cellular));
    assert!(!changed(None));
    assert!(!changed(None));
    assert!(!changed(Unknown));
    assert!(changed(Cellular));
    assert!(changed(Wifi));
}

/// Root `nsh` component for the Two-Layer Apple HIG × Authentic Alan Liquid Glass shell,
/// wired directly to [`controller::AlanIosController`] with fine-grained reactive slices.
#[component]
pub fn AlanIosApp() -> impl IntoElement {
    crate::ota_update::ensure_crypto_provider();
    let ui_state = signal(MobileUiState::default());
    let active_sheet = signal(ActiveSheet::None);
    let expanded_steps = signal(BTreeSet::<String>::new());
    let collapsed_groups = signal(BTreeSet::<String>::new());
    let needs_you_filter = signal(false);
    let manual_token_expanded = signal(false);

    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let send = machines::spawn(
        default_paired_host_path(),
        build_default_platform(),
        Arc::new(IrohApConnector::default()),
        move |state| {
            let _ = state_tx.send(state);
        },
    );
    let native = send.clone();
    let dispatch: ActionCallback = Arc::new(move |a| native(None, a));
    drop(spawn(async move {
        let mut was_connecting = false;
        while let Some(next_state) = state_rx.recv().await {
            if ui_state.with_untracked(|s| s.selection) != next_state.selection {
                let _ = active_sheet.try_set(ActiveSheet::None);
                let _ = manual_token_expanded.try_set(false);
                let _ = needs_you_filter.try_set(false);
                let _ = collapsed_groups.try_set(Default::default());
                let _ = expanded_steps.try_set(Default::default());
            }
            let is_connecting = matches!(next_state.transport_state, TransportState::Connecting);
            let should_dismiss = should_auto_dismiss_host_settings(
                was_connecting,
                &next_state,
                idle_settings(
                    active_sheet.get_untracked(),
                    manual_token_expanded.get_untracked(),
                    &next_state,
                ),
            );
            let _ = ui_state.try_set(next_state);
            if should_dismiss {
                haptic(Haptic::Notification(HapticNotification::Success));
                let _ = active_sheet.try_set(ActiveSheet::None);
            }
            was_connecting = is_connecting;
        }
    }));
    register_app_dispatcher(Arc::clone(&dispatch));
    #[cfg(target_os = "ios")]
    {
        crate::platform_ios::install_wake_notification_handler();
        // NSH reports actual scene transitions. Control Center, camera and
        // biometric prompts can temporarily make an otherwise visible app inactive.
        let background = std::cell::Cell::new(false);
        let route = std::cell::Cell::new(NetworkKind::Unknown);
        let network_dispatch = Arc::clone(&dispatch);
        effect(move || {
            let hidden = lifecycle() == nsh_core::platform::Lifecycle::Background;
            // Observe even in the background so foreground reattach consumes
            // the latest route without a second, simultaneous reconnect.
            let changed = network_route_changed(&route, network().kind);
            if background.replace(hidden) != hidden {
                dispatch_lifecycle_event(if hidden {
                    AppLifecycleEvent::DidEnterBackground
                } else {
                    AppLifecycleEvent::WillEnterForeground
                });
            } else if !hidden && changed {
                network_dispatch(UiAction::NetworkChanged);
            }
        });
    }

    mascot::install_clock(move || ui_state.with(mascot::should_animate_state));

    let route_memo = computed(move || ui_state.with(|s| (s.selection, s.route.clone())));
    let transport_memo = computed(move || ui_state.with(|s| s.transport_state.clone()));
    let hero_screen_memo = computed(move || ui_state.with(mascot::hero_screen_key));
    effect(move || {
        if hero_screen_memo.get().is_some() {
            mascot::reset_hero_idle();
        }
    });
    let machine_counts = computed(move || {
        ui_state.with(|s| {
            (
                s.machines.len(),
                s.machines
                    .iter()
                    .filter(|m| m.status == machines::MachineStatus::Online)
                    .count(),
            )
        })
    });
    let chrome_memo = computed(move || {
        ui_state.with(|s| {
            (
                s.host_label.clone(),
                s.transport_state.clone(),
                s.update_status.clone(),
                s.pairing_status.clone().or_else(|| s.status_banner.clone()),
                s.installed_version.clone(),
            )
        })
    });
    let home_memo = computed(move || {
        ui_state.with(|s| {
            (
                s.snapshot.workstreams.clone(),
                s.home_feedback(),
                s.machines.clone(),
                s.host_label.clone(),
            )
        })
    });
    let detail_memo = computed(move || {
        ui_state.with(|s| {
            (
                s.snapshot.workstreams.clone(),
                s.snapshot.yields.clone(),
                s.tape_by_agent.clone(),
                s.host_label.clone(),
                s.yield_drafts.clone(),
                s.focused_yield_id.clone(),
                s.status_banner.clone(),
            )
        })
    });

    let open_settings_sheet: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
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
    let open_actions_sheet: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |agent_path| {
        active_sheet.set(ActiveSheet::WorkstreamActions { agent_path });
    });
    let toggle_steps: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |step_id| {
        expanded_steps.update(|set| {
            if !set.remove(&step_id) {
                set.insert(step_id);
            }
        });
    });
    let toggle_group: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |group_key| {
        collapsed_groups.update(|set| {
            if !set.remove(&group_key) {
                set.insert(group_key);
            }
        });
    });
    let toggle_filter: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        needs_you_filter.update(|flag| *flag = !*flag);
    });
    let clear_filter: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        needs_you_filter.set(false);
    });
    let toggle_manual_token: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        manual_token_expanded.update(|open| *open = !*open);
    });

    let route_send = send.clone();
    let route_open_settings = Arc::clone(&open_settings_sheet);
    let route_open_diff = Arc::clone(&open_diff_sheet);
    let route_open_actions = Arc::clone(&open_actions_sheet);
    let route_toggle_steps = Arc::clone(&toggle_steps);
    let route_toggle_group = Arc::clone(&toggle_group);
    let route_toggle_filter = Arc::clone(&toggle_filter);
    let route_clear_filter = Arc::clone(&clear_filter);

    let screen_content = each(
        move || vec![route_memo.get()],
        |route| route.clone(),
        move |route_sig, _| {
            let (selection, route) = route_sig.get();
            let route_dispatch = machines::scoped(&route_send, selection);
            match route {
                MobileRoute::Home => {
                    let home_scroll_ref = element_ref();
                    let list_open_ws_cb = Arc::clone(&route_dispatch);
                    let list_open_settings = Arc::clone(&route_open_settings);
                    let list_toggle_group = Arc::clone(&route_toggle_group);
                    let list_clear_filter = Arc::clone(&route_clear_filter);
                    let list_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let list_view = each(
                        move || {
                            let val = (
                                home_memo.get(),
                                needs_you_filter.get(),
                                collapsed_groups.get(),
                                safe_area(),
                            );
                            let r = list_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (
                                _,
                                (
                                    (workstreams, feedback, machines, host_label),
                                    filter_only,
                                    collapsed,
                                    reported,
                                ),
                            ) = entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let open_cb = Arc::clone(&list_open_ws_cb);
                            let history = Arc::clone(&list_open_ws_cb);
                            home_list_view(
                                &workstreams,
                                &feedback,
                                &host_label,
                                filter_only,
                                &collapsed,
                                insets,
                                Arc::clone(&list_toggle_group),
                                Arc::new(move |path| open_cb(UiAction::OpenWorkstream(path))),
                                Arc::clone(&list_open_settings),
                                Arc::clone(&list_clear_filter),
                                Arc::new(move || {
                                    active_sheet.set(ActiveSheet::History);
                                    history(UiAction::History(
                                        controller::history::HistoryAction::Open,
                                    ));
                                }),
                                &machines,
                                list_open_ws_cb.clone(),
                            )
                        },
                    );

                    let top_open_settings = Arc::clone(&route_open_settings);
                    let top_toggle_filter = Arc::clone(&route_toggle_filter);
                    let top_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let top_scroll = home_scroll_ref;
                    let top_chrome = each(
                        move || {
                            let val = (
                                chrome_memo.get(),
                                needs_you_filter.get(),
                                safe_area(),
                                machine_counts.get(),
                            );
                            let r = top_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (
                                _,
                                (
                                    (host_label, transport, update, _, _),
                                    filter_only,
                                    reported,
                                    (count, online),
                                ),
                            ) = entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let title = if count > 1 {
                                format!("{online} of {count} online")
                            } else {
                                host_label
                            };
                            home_top_chrome(
                                &title,
                                (count <= 1).then_some(&transport),
                                &update,
                                filter_only,
                                insets,
                                Some(top_scroll),
                                Arc::clone(&top_toggle_filter),
                                Arc::clone(&top_open_settings),
                            )
                        },
                    );

                    let dock_cb = Arc::clone(&route_dispatch);
                    let dock_scroll = home_scroll_ref;
                    let bottom_dock = each(
                        move || {
                            let host = ui_state.with(|s| s.host_label.clone());
                            if host.is_empty() {
                                Vec::new()
                            } else {
                                vec![host]
                            }
                        },
                        |host| host.clone(),
                        move |_, _| {
                            let dock_insets =
                                effective_safe_area_insets(safe_area(), cfg!(target_os = "ios"));
                            home_quick_dispatch_dock(
                                move || ui_state.with(MobileUiState::capture_label),
                                move || active_sheet.set(ActiveSheet::CaptureTarget),
                                move || ui_state.with(|s| s.capture_draft.clone()),
                                dock_insets,
                                Some(dock_scroll),
                                &dock_cb,
                            )
                        },
                    );

                    view()
                        .relative()
                        .flex()
                        .flex_col()
                        .w_full()
                        .h_full()
                        .bg(ThemePalette::BG_CANVAS)
                        .child(
                            scroll()
                                .element_ref(&home_scroll_ref)
                                .flex_1()
                                .w_full()
                                .child(list_view),
                        )
                        .child(top_chrome)
                        .child(bottom_dock)
                }
                MobileRoute::WorkstreamDetail { agent_path } => {
                    let detail_scroll_ref = element_ref();
                    let tape_agent = agent_path.clone();
                    let tape_toggle = Arc::clone(&route_toggle_steps);
                    let evidence_dispatch = Arc::clone(&route_dispatch);
                    let tape_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let tape_view = each(
                        move || {
                            let val = (
                                detail_memo.get(),
                                transport_memo.get(),
                                expanded_steps.get(),
                                safe_area(),
                            );
                            let r = tape_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (
                                _,
                                (
                                    (workstreams, yields, tapes, _, _, focused_yield_id, _),
                                    transport,
                                    expanded,
                                    reported,
                                ),
                            ) = entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let running_total = workstreams
                                .iter()
                                .filter(|w| {
                                    w.pending_yield_count == 0
                                        && w.activity == WorkstreamActivity::Running
                                })
                                .count();
                            let ws = workstreams
                                .iter()
                                .find(|w| w.agent_path == tape_agent)
                                .cloned()
                                .unwrap_or_else(|| fallback_workstream_summary(&tape_agent));
                            let ws_yields: Vec<_> = yields
                                .iter()
                                .filter(|y| y.agent_path == tape_agent)
                                .cloned()
                                .collect();
                            let blocking =
                                select_blocking_yield(&ws_yields, focused_yield_id.as_deref());
                            let tape = tapes.get(&tape_agent).cloned().unwrap_or_default();
                            let active_status = mascot::detail_status(
                                &ws,
                                blocking.is_some(),
                                &transport,
                                running_total,
                            );
                            let inspect = ws.continuity.as_ref().map(|(obs, _)| {
                                let action = controller::history::HistoryAction::Evidence(
                                    ws.agent_path.clone(),
                                    Arc::new(obs.clone()),
                                );
                                let send = Arc::clone(&evidence_dispatch);
                                Box::new(move || {
                                    active_sheet.set(ActiveSheet::History);
                                    send(UiAction::History(action.clone()));
                                }) as Box<dyn Fn()>
                            });
                            detail_with_evidence(
                                &ws,
                                blocking,
                                &tape,
                                &expanded,
                                active_status,
                                insets,
                                Arc::clone(&tape_toggle),
                                matches!(transport, TransportState::Connected { .. }),
                                inspect,
                            )
                        },
                    );

                    let top_agent = agent_path.clone();
                    let back_cb = Arc::clone(&route_dispatch);
                    let actions_cb = Arc::clone(&route_open_actions);
                    let top_scroll = detail_scroll_ref;
                    let top_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let top_chrome = each(
                        move || {
                            let val = (detail_memo.get(), safe_area());
                            let r = top_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, ((workstreams, _, _, host_label, _, _, _), reported)) =
                                entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let ws = workstreams
                                .iter()
                                .find(|w| w.agent_path == top_agent)
                                .cloned()
                                .unwrap_or_else(|| fallback_workstream_summary(&top_agent));
                            let subtitle = if host_label.is_empty() {
                                format!("Agent #{}", ws.pid)
                            } else {
                                host_label
                            };
                            let on_back_dispatch = Arc::clone(&back_cb);
                            let on_actions = Arc::clone(&actions_cb);
                            let actions_path = ws.agent_path.clone();
                            detail_top_chrome(
                                &ws.title,
                                &subtitle,
                                insets,
                                Some(top_scroll),
                                Arc::new(move || on_back_dispatch(UiAction::NavigateHome)),
                                Arc::new(move || on_actions(actions_path.clone())),
                            )
                        },
                    );

                    let dock_agent = agent_path;
                    let dock_open_diff = Arc::clone(&route_open_diff);
                    let dock_cb = Arc::clone(&route_dispatch);
                    let dock_scroll = detail_scroll_ref;
                    let dock_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let bottom_dock = each(
                        move || {
                            let (
                                workstreams,
                                yields,
                                _,
                                _,
                                yield_drafts,
                                focused_yield_id,
                                status_banner,
                            ) = detail_memo.get();
                            let ws = workstreams
                                .into_iter()
                                .find(|w| w.agent_path == dock_agent)
                                .unwrap_or_else(|| fallback_workstream_summary(&dock_agent));
                            let ws_yields: Vec<_> = yields
                                .into_iter()
                                .filter(|y| y.agent_path == dock_agent)
                                .collect();
                            let blocking =
                                select_blocking_yield(&ws_yields, focused_yield_id.as_deref())
                                    .cloned();
                            let yield_draft = blocking
                                .as_ref()
                                .and_then(|c| {
                                    yield_drafts
                                        .get(&(c.agent_path.clone(), c.id.clone()))
                                        .cloned()
                                })
                                .unwrap_or_default();
                            let reported = safe_area();
                            let key = (
                                ws.agent_path.clone(),
                                blocking.as_ref().map(|c| c.id.clone()),
                                status_banner.clone(),
                            );
                            let r = dock_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(key, r, ws, blocking, status_banner, yield_draft, reported)]
                        },
                        |(key, _, _, _, _, _, _)| key.clone(),
                        move |entry, _| {
                            let (_, _, ws, blocking, status_banner, yield_draft, reported) =
                                entry.get();
                            let insets =
                                effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                            let guidance_agent = ws.agent_path.clone();
                            workstream_detail_bottom_dock(
                                &ws,
                                blocking.as_ref(),
                                status_banner.as_deref(),
                                yield_draft,
                                move || {
                                    ui_state.with(|s| {
                                        s.guidance_drafts
                                            .get(&guidance_agent)
                                            .cloned()
                                            .unwrap_or_default()
                                    })
                                },
                                insets,
                                Some(dock_scroll),
                                Arc::clone(&dock_open_diff),
                                &dock_cb,
                            )
                        },
                    );

                    view()
                        .relative()
                        .flex()
                        .flex_col()
                        .w_full()
                        .h_full()
                        .bg(ThemePalette::BG_CANVAS)
                        .child(
                            scroll()
                                .element_ref(&detail_scroll_ref)
                                .flex_1()
                                .w_full()
                                .child(tape_view),
                        )
                        .child(top_chrome)
                        .child(bottom_dock)
                }
            }
        },
    );

    let sheet_close = Arc::clone(&close_sheet);

    let active_sheet_overlay = each(
        move || {
            let current = active_sheet.get();
            if current == ActiveSheet::None {
                Vec::new()
            } else {
                let (selection, menu) = ui_state.with(|s| {
                    let menu = match &current {
                        ActiveSheet::WorkstreamActions { agent_path } => s.action_menu(agent_path),
                        _ => None,
                    };
                    (s.selection, menu)
                });
                vec![(selection, current, menu)]
            }
        },
        |sheet| sheet.clone(),
        move |sheet_sig, _| {
            let (selection, sheet, menu) = sheet_sig.get();
            let sheet_cb = machines::scoped(&send, selection);
            let insets = effective_safe_area_insets(safe_area(), cfg!(target_os = "ios"));
            match sheet {
                ActiveSheet::None => view().hidden().into_element(),
                ActiveSheet::History => sheets::history::history_sheet(
                    ui_state,
                    insets,
                    Arc::clone(&sheet_cb),
                    Arc::clone(&sheet_close),
                )
                .into_element(),
                ActiveSheet::CaptureTarget => sheets::capture::target_sheet(
                    ui_state,
                    insets,
                    Arc::clone(&sheet_cb),
                    Arc::clone(&sheet_close),
                )
                .into_element(),
                ActiveSheet::HostSettings => {
                    let cb = Arc::clone(&sheet_cb);
                    let close = Arc::clone(&sheet_close);
                    let conn_cb = Arc::clone(&cb);
                    let access = computed(move || ui_state.with(MobileUiState::client_access));
                    let conn_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let conn_slot = each(
                        move || {
                            let val = (chrome_memo.get(), access.get());
                            let r = conn_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, ((host_label, transport, _, banner, _), access)) = entry.get();
                            sheets::access::connection(
                                &host_label,
                                &transport,
                                banner.as_deref(),
                                access,
                                &conn_cb,
                            )
                        },
                    );
                    let ota_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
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
                    let pairing_state =
                        computed(move || ui_state.with(MobileUiState::pairing_action_state));
                    let pairing_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let pairing_cb = Arc::clone(&cb);
                    let pairing_slot = each(
                        move || {
                            let val = pairing_state.get();
                            let r = pairing_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            vec![(r, val)]
                        },
                        |(r, _)| *r,
                        move |entry, _| {
                            let (_, state) = entry.get();
                            pairing_actions_section(state, &pairing_cb)
                        },
                    );
                    let manual_cb = Arc::clone(&cb);
                    let manual_toggle = Arc::clone(&toggle_manual_token);
                    let manual_slot = each(
                        move || vec![manual_token_expanded.get()],
                        |expanded| *expanded,
                        move |expanded_sig, _| {
                            manual_token_section(
                                expanded_sig.get(),
                                move || ui_state.with(|s| s.pairing_token_draft.clone()),
                                Arc::new(move || {
                                    ui_state.with_untracked(|s| s.pairing_token_draft.clone())
                                }),
                                Arc::clone(&manual_toggle),
                                &manual_cb,
                            )
                        },
                    );
                    host_settings_sheet_with_slots(
                        conn_slot,
                        pairing_slot,
                        manual_slot,
                        update_slot,
                        insets,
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
                ActiveSheet::WorkstreamActions { agent_path } => {
                    let ws = ui_state.with_untracked(|s| {
                        s.snapshot
                            .workstreams
                            .iter()
                            .find(|w| w.agent_path == agent_path)
                            .cloned()
                            .unwrap_or_else(|| fallback_workstream_summary(&agent_path))
                    });
                    let send = Arc::clone(&sheet_cb);
                    let recent = Arc::new(move || {
                        active_sheet.set(ActiveSheet::History);
                        send(UiAction::History(
                            controller::history::HistoryAction::Recent(Some(agent_path.clone())),
                        ));
                    });
                    workstream_actions_sheet(
                        &ws,
                        menu,
                        recent,
                        insets,
                        &sheet_cb,
                        Arc::clone(&sheet_close),
                    )
                    .into_element()
                }
            }
        },
    );

    view()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(ThemePalette::BG_CANVAS)
        .child(screen_content)
        .child(active_sheet_overlay)
}
