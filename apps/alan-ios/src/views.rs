//! Thin `nsh` (`nsh-core` / `nsh-ui-sdk`) mobile HITE view layer for `apps/alan-ios`.
//!
//! Renders the three focused mobile screens:
//! 1. **Yield Triage Cards** (evidence/diff preview + FaceID-gated Approve / Reject)
//! 2. **Active Workstreams** (live progress, Guidance input, Interrupt / Takeover)
//! 3. **Quick Capture** (voice dictation + text composer + Personal/Workstream target selector)

use nsh_core::prelude::*;

use crate::ap_model::{CaptureTarget, MobileSnapshot, WorkstreamSummary, YieldCard};
use crate::controller::MobileTab;
use crate::remote_client::TransportState;

/// Pure view model passed into the thin NSH root component.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MobileUiState {
    pub active_tab: MobileTab,
    pub host_label: String,
    pub transport_state: TransportState,
    pub focused_yield_id: Option<String>,
    pub snapshot: MobileSnapshot,
    pub capture_draft: String,
    pub selected_capture_agent: Option<String>,
    pub status_banner: Option<String>,
}

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

/// Top connection and lease status bar showing truthful host reachability.
pub fn status_header(state: &MobileUiState) -> View {
    let transport_badge = match &state.transport_state {
        TransportState::Connected { transport_path } => format!("Live ({transport_path})"),
        TransportState::Connecting => "Connecting…".to_string(),
        TransportState::Suspended { .. } => "Suspended".to_string(),
        TransportState::Offline { .. } => "Offline".to_string(),
        TransportState::Disconnected => "Not Paired".to_string(),
    };
    let host_title = if state.host_label.is_empty() {
        "Alan Anywhere".to_string()
    } else {
        state.host_label.clone()
    };

    hstack()
        .w_full()
        .px(px(16.0))
        .py(px(12.0))
        .justify_between()
        .bg(rgb(0x14161A))
        .child(text(host_title).text_color(rgb(0xF5F7FA)))
        .child(text(transport_badge).text_color(rgb(0x8FA3BF)))
}

/// Screen 1: Yield Triage Cards with bounded diff/evidence previews and FaceID badges.
pub fn yields_view(yields: &[YieldCard], focused_yield_id: Option<&str>) -> View {
    let mut list = vstack().w_full().gap(px(12.0)).p(px(16.0));
    if yields.is_empty() {
        return list.child(
            text("No pending Yields. Your Workstreams are clear.").text_color(rgb(0x94A3B8)),
        );
    }

    for card in yields {
        let is_focused = focused_yield_id == Some(card.id.as_str());
        let border_color = if is_focused {
            rgb(0x3B82F6)
        } else {
            rgb(0x272B33)
        };
        let mut container = vstack()
            .w_full()
            .gap(px(8.0))
            .p(px(14.0))
            .bg(rgb(0x1B1F27))
            .border_1()
            .border_color(border_color)
            .rounded(px(12.0))
            .child(
                hstack()
                    .w_full()
                    .justify_between()
                    .child(text(card.title.clone()).text_color(rgb(0xF8FAFC)))
                    .child(
                        text(if card.requires_biometric {
                            "FaceID Required"
                        } else {
                            "Input"
                        })
                        .text_color(rgb(0xF59E0B)),
                    ),
            );

        if let Some(detail) = &card.detail {
            container = container.child(text(detail.clone()).text_color(rgb(0xCBD5E1)));
        }
        if let Some(diff) = &card.diff_preview {
            container = container.child(
                vstack()
                    .w_full()
                    .p(px(10.0))
                    .bg(rgb(0x0F1217))
                    .rounded(px(8.0))
                    .child(text(diff.clone()).text_color(rgb(0xA7F3D0))),
            );
        }
        let mut actions = hstack().gap(px(8.0));
        for choice in card.choices() {
            actions = actions.child(
                hstack()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(if YieldCard::is_reject_choice(&choice) {
                        rgb(0x3F1D24)
                    } else {
                        rgb(0x1D4ED8)
                    })
                    .child(text(choice).text_color(rgb(0xFFFFFF))),
            );
        }
        container = container.child(actions);
        list = list.child(container);
    }
    list
}

/// Screen 2: Active Workstreams with live progress, Guidance hint, and Interrupt/Takeover.
pub fn workstreams_view(workstreams: &[WorkstreamSummary]) -> View {
    let mut list = vstack().w_full().gap(px(12.0)).p(px(16.0));
    if workstreams.is_empty() {
        return list
            .child(text("No active Workstreams on the paired Mac.").text_color(rgb(0x94A3B8)));
    }
    for ws in workstreams {
        let mut actions = hstack()
            .gap(px(8.0))
            .child(
                hstack()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x272B33))
                    .child(text("Guide").text_color(rgb(0xE2E8F0))),
            )
            .child(
                hstack()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x4C1D24))
                    .child(text("Interrupt").text_color(rgb(0xFCA5A5))),
            );
        if ws.delegation.is_some_and(|d| d.action == "takeover") {
            actions = actions.child(
                hstack()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x1E3A8A))
                    .child(text("Takeover").text_color(rgb(0xBFDBFE))),
            );
        }

        let card = vstack()
            .w_full()
            .gap(px(6.0))
            .p(px(14.0))
            .bg(rgb(0x1B1F27))
            .rounded(px(12.0))
            .child(
                hstack()
                    .w_full()
                    .justify_between()
                    .child(text(ws.title.clone()).text_color(rgb(0xF8FAFC)))
                    .child(text(ws.activity.label()).text_color(rgb(0x38BDF8))),
            )
            .child(actions);
        list = list.child(card);
    }
    list
}

/// Screen 3: Quick Capture voice/text composer with Personal / Workstream target selector.
pub fn capture_view(targets: &[CaptureTarget], selected_agent: Option<&str>, draft: &str) -> View {
    let mut target_row = hstack().gap(px(8.0));
    for target in targets {
        let selected = selected_agent == Some(target.agent_path.as_str());
        target_row = target_row.child(
            hstack()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(16.0))
                .bg(if selected {
                    rgb(0x2563EB)
                } else {
                    rgb(0x1F242D)
                })
                .child(text(target.label.clone()).text_color(rgb(0xF8FAFC))),
        );
    }

    vstack()
        .w_full()
        .gap(px(12.0))
        .p(px(16.0))
        .child(text("Quick Capture").text_color(rgb(0xF8FAFC)))
        .child(target_row)
        .child(
            vstack()
                .w_full()
                .p(px(12.0))
                .bg(rgb(0x1B1F27))
                .rounded(px(10.0))
                .child(
                    text(if draft.is_empty() {
                        "Dictate or type a task…".to_string()
                    } else {
                        draft.to_string()
                    })
                    .text_color(rgb(0xE2E8F0)),
                ),
        )
        .child(
            hstack()
                .gap(px(10.0))
                .child(
                    hstack()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x272B33))
                        .child(text("Voice").text_color(rgb(0xF8FAFC))),
                )
                .child(
                    hstack()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x2563EB))
                        .child(text("Dispatch").text_color(rgb(0xFFFFFF))),
                ),
        )
}

/// Bottom mobile navigation tab bar for the 3 HITE screens.
pub fn tab_bar(active: MobileTab, on_select: impl Fn(MobileTab) + Copy + 'static) -> View {
    let tabs = [
        (MobileTab::Yields, "Yields"),
        (MobileTab::Workstreams, "Workstreams"),
        (MobileTab::Capture, "Capture"),
    ];
    let mut bar = hstack()
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .justify_around()
        .bg(rgb(0x14161A));
    for (tab, label) in tabs {
        let is_active = tab == active;
        bar = bar.child(
            hstack()
                .px(px(12.0))
                .py(px(6.0))
                .cursor_pointer()
                .on_press(move || on_select(tab))
                .child(text(label).text_color(if is_active {
                    rgb(0x60A5FA)
                } else {
                    rgb(0x94A3B8)
                })),
        );
    }
    bar
}
