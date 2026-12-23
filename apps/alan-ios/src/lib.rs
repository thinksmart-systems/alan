//! `alan-ios`: Pure-Rust native `nsh` iOS HITE companion for Alan Anywhere (ADR-0072 M3).
//!
//! Operates strictly over remote `aP` (`alan/ap/1` over Iroh QUIC) with all iOS
//! system hooks isolated in [`platform_ios`].

pub mod ap_model;
pub mod controller;
pub mod ota_update;
pub mod platform_ios;
pub mod remote_client;
pub mod views;

#[cfg(test)]
mod hig_tests;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::prelude::*;

use crate::controller::{AlanIosController, MobileTab, UiAction};
use crate::platform_ios::{AppLifecycleEvent, PlatformIos, default_paired_host_path};
#[cfg(not(target_os = "ios"))]
use crate::platform_ios::{default_device_key_path, load_or_create_persisted_device_key};
use crate::remote_client::IrohApConnector;
use crate::views::{
    ActionCallback, MobileUiState, capture_view, effective_safe_area_insets, status_header,
    tab_bar, workstreams_view, yields_view,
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

/// Root `nsh` component for the mobile companion shell, wired directly to [`AlanIosController`].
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

    let header_cb = Arc::clone(&dispatch);
    let body_cb = Arc::clone(&dispatch);
    let tab_cb = Arc::clone(&dispatch);

    view()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(rgb(0x0B0D11))
        .child(each(
            move || vec![(ui_state.get(), safe_area())],
            |_| "header",
            move |entry, _| {
                let (state, reported) = entry.get();
                let insets = effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                status_header(&state, insets, &header_cb)
            },
        ))
        .child(scroll().flex_1().w_full().child(each(
            move || vec![(ui_state.get(), safe_area())],
            |(s, _)| s.active_tab,
            move |entry, _| {
                let (state, reported) = entry.get();
                let insets = effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                match state.active_tab {
                    MobileTab::Yields => yields_view(
                        &state.snapshot.yields,
                        state.focused_yield_id.as_deref(),
                        &state.yield_drafts,
                        insets,
                        &body_cb,
                    ),
                    MobileTab::Workstreams => workstreams_view(
                        &state.snapshot.workstreams,
                        &state.guidance_drafts,
                        insets,
                        &body_cb,
                    ),
                    MobileTab::Capture => capture_view(
                        &state.snapshot.capture_targets,
                        state.selected_capture_agent.as_deref(),
                        &state.capture_draft,
                        insets,
                        &body_cb,
                    ),
                }
            },
        )))
        .child(each(
            move || vec![(ui_state.with(|s| s.active_tab), safe_area())],
            |(tab, _)| *tab,
            move |entry, _| {
                let (active, reported) = entry.get();
                let insets = effective_safe_area_insets(reported, cfg!(target_os = "ios"));
                tab_bar(active, insets, &tab_cb)
            },
        ))
}
