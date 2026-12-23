//! `alan-ios`: Pure-Rust native `nsh` iOS HITE companion for Alan Anywhere (ADR-0072 M3).
//!
//! Operates strictly over remote `aP` (`alan/ap/1` over Iroh QUIC) with all iOS
//! system hooks isolated in [`platform_ios`].

pub mod ap_model;
pub mod controller;
pub mod platform_ios;
pub mod remote_client;
pub mod views;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use nsh_core::prelude::*;

use crate::controller::{AlanIosController, MobileTab, UiAction};
use crate::platform_ios::{
    PlatformIos, default_device_key_path, load_or_create_persisted_device_key,
};
use crate::remote_client::IrohApConnector;
use crate::views::{
    ActionCallback, MobileUiState, capture_view, status_header, tab_bar, workstreams_view,
    yields_view,
};

/// iOS bundle identifier for the Alan Anywhere companion app.
pub const APP_ID: &str = "systems.thinksmart.alan.ios";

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
                while let Some(action) = rx.recv().await {
                    let next_state = controller.handle_action(action).await;
                    on_state(next_state);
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
    );
    let ui_state = signal(controller.ui_state());
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |next_state| {
            ui_state.set(next_state);
        }),
    );

    let header_cb = Arc::clone(&dispatch);
    let body_cb = Arc::clone(&dispatch);
    let tab_cb = Arc::clone(&dispatch);

    view()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(rgb(0x0B0D11))
        .justify_between()
        .child(each(
            move || vec![ui_state.get()],
            |_| "header",
            move |state, _| {
                let state = state.get();
                status_header(&state, &header_cb)
            },
        ))
        .child(each(
            move || vec![ui_state.get()],
            |s| s.active_tab,
            move |state, _| {
                let state = state.get();
                match state.active_tab {
                    MobileTab::Yields => yields_view(
                        &state.snapshot.yields,
                        state.focused_yield_id.as_deref(),
                        &body_cb,
                    ),
                    MobileTab::Workstreams => {
                        workstreams_view(&state.snapshot.workstreams, &body_cb)
                    }
                    MobileTab::Capture => capture_view(
                        &state.snapshot.capture_targets,
                        state.selected_capture_agent.as_deref(),
                        &state.capture_draft,
                        &body_cb,
                    ),
                }
            },
        ))
        .child(each(
            move || vec![ui_state.with(|s| s.active_tab)],
            |tab| *tab,
            move |active, _| tab_bar(active.get(), &tab_cb),
        ))
}
