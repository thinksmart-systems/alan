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

use nsh_core::prelude::*;

use crate::controller::MobileTab;
use crate::views::{
    MobileUiState, capture_view, status_header, tab_bar, workstreams_view, yields_view,
};

/// iOS bundle identifier for the Alan Anywhere companion app.
pub const APP_ID: &str = "systems.thinksmart.alan.ios";

/// Root `nsh` component for the mobile companion shell.
#[component]
pub fn AlanIosApp() -> impl IntoElement {
    let ui_state = signal(MobileUiState::default());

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
                status_header(&state)
            },
        ))
        .child(each(
            move || vec![ui_state.get()],
            |s| s.active_tab,
            move |state, _| {
                let state = state.get();
                match state.active_tab {
                    MobileTab::Yields => {
                        yields_view(&state.snapshot.yields, state.focused_yield_id.as_deref())
                    }
                    MobileTab::Workstreams => workstreams_view(&state.snapshot.workstreams),
                    MobileTab::Capture => capture_view(
                        &state.snapshot.capture_targets,
                        state.selected_capture_agent.as_deref(),
                        &state.capture_draft,
                    ),
                }
            },
        ))
        .child(each(
            move || vec![ui_state.with(|s| s.active_tab)],
            |tab| *tab,
            move |active, _| {
                tab_bar(active.get(), move |next_tab| {
                    ui_state.update(|s| s.active_tab = next_tab);
                })
            },
        ))
}
