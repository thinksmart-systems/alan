//! Native iOS detent sheets (`UISheetPresentationController` via `nsh_core::element::modal`)
//! for progressive disclosure in `apps/alan-ios`:
//! 1. **Settings & Hosts Sheet** (`Medium`/`Large`): Paired Machines, QR pairing,
//!    paste `alan-pair-v1:...` token, `Version 0.2.2`, and OTA `Check for Updates` / `Install`.
//! 2. **Diff Sheet** (`Large`): full-height unified diff viewer with green/red lines
//!    and `Approve with Face ID`.
//! 3. **Workstream Actions Sheet** (`Medium`): `Takeover` / `Hand Back` (ADR-0071) and
//!    `Interrupt Run` invoked from the Detail top-right `···` Liquid Glass button.

use std::sync::Arc;

use nsh_core::LineHeight;
use nsh_core::element::{input, modal};
use nsh_core::prelude::*;

use crate::ap_model::{WorkstreamSummary, YieldCard};
use crate::controller::UiAction;
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::theme::{
    HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_MIN_TAP_TARGET_PT, INNER_PREVIEW_RADIUS_PT,
    PILL_RADIUS_PT, ThemePalette, icons,
};
use crate::views::{ActionCallback, MobileUiState, SafeAreaInsets, pill_button};

pub(crate) mod capture;
pub(crate) mod history;

/// Which native iOS sheet (if any) is currently presented.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveSheet {
    #[default]
    None,
    /// Paired machines, QR/token pairing, version, and OTA updates.
    HostSettings,
    /// Live destinations for typed and dictated drafts on Home.
    CaptureTarget,
    History,
    /// Full-height unified diff viewer for a pending Yield card (`(agent_path, request_id)`).
    DiffEvidence {
        agent_path: String,
        request_id: String,
    },
    /// Secondary Workstream actions (`Takeover` / `Hand Back`, `Interrupt Run`).
    WorkstreamActions {
        agent_path: String,
    },
}

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

fn sheet_header(
    title: impl Into<SharedString>,
    subtitle: Option<String>,
    on_close: impl Fn() + 'static,
) -> View {
    let mut left = vstack().flex_1().min_w(px(0.0)).gap(px(2.0));
    if let Some(sub) = subtitle {
        left = left.child(
            text(sub)
                .text_size(px(11.5))
                .font_family("Menlo")
                .text_color(ThemePalette::TEXT_SECONDARY)
                .truncate(),
        );
    }
    left = left.child(
        text(title.into())
            .text_size(px(20.0))
            .font_weight(FontWeight::BOLD)
            .letter_spacing(px(-0.4))
            .text_color(ThemePalette::TEXT_PRIMARY),
    );
    hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .child(left)
        .child(
            hstack()
                .w(px(HIG_MIN_TAP_TARGET_PT))
                .h(px(HIG_MIN_TAP_TARGET_PT))
                .role(AccessibilityRole::Button)
                .label("Close")
                .justify_center()
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::BORDER_HAIRLINE)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    on_close();
                })
                .child(icons::symbol_svg(
                    icons::CLOSE,
                    15.0,
                    ThemePalette::TEXT_SECONDARY,
                )),
        )
}

fn grouped_section(title: &'static str, card_content: View) -> View {
    vstack()
        .w_full()
        .gap(px(7.0))
        .child(
            text(title)
                .px(px(16.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .letter_spacing(px(0.3))
                .text_color(ThemePalette::TEXT_SECONDARY),
        )
        .child(
            vstack()
                .w_full()
                .bg(ThemePalette::SURFACE_GROUPED_CARD)
                .rounded(px(16.0))
                .border_curve(BorderCurve::Continuous)
                .overflow_hidden()
                .child(card_content),
        )
}

fn inset_divider() -> View {
    view()
        .w_full()
        .pl(px(16.0))
        .child(view().w_full().h(px(0.5)).bg(ThemePalette::BORDER_HAIRLINE))
}

/// Paired machine hero card inside Settings & Hosts Sheet.
pub fn host_connection_section(
    host_label: &str,
    transport_state: &TransportState,
    status_banner: Option<&str>,
) -> View {
    let is_paired = !host_label.is_empty();
    let host_name = if is_paired {
        host_label.to_string()
    } else {
        "No Machine Paired".to_string()
    };
    let (transport_detail, status_text, status_color, badge_bg, badge_fg) = match transport_state {
        TransportState::Connected { transport_path } => (
            match transport_path.as_str() {
                "relay" => "Via relay",
                "direct" => "Direct connection",
                _ => "Connected",
            }
            .into(),
            "Online",
            ThemePalette::STATUS_LIVE,
            ThemePalette::STATUS_LIVE_TINT,
            ThemePalette::STATUS_LIVE,
        ),
        TransportState::Connecting => (
            "Contacting machine…".to_string(),
            "Connecting",
            ThemePalette::STATUS_AMBER,
            ThemePalette::STATUS_AMBER_TINT,
            ThemePalette::STATUS_AMBER,
        ),
        TransportState::Suspended { .. } => (
            "Waiting to resume".into(),
            "Standby",
            ThemePalette::TEXT_TERTIARY,
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_SECONDARY,
        ),
        TransportState::Offline { reason } => (
            reason.clone(),
            "Offline",
            ThemePalette::STATUS_DANGER,
            ThemePalette::STATUS_DANGER_TINT,
            ThemePalette::STATUS_DANGER,
        ),
        TransportState::Disconnected => (
            "Scan QR to connect".to_string(),
            "Not Paired",
            ThemePalette::TEXT_TERTIARY,
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_SECONDARY,
        ),
    };

    let mut content = vstack().w_full().child(
        hstack()
            .w_full()
            .px(px(16.0))
            .py(px(14.0))
            .gap(px(12.0))
            .child(
                hstack()
                    .w(px(40.0))
                    .h(px(40.0))
                    .justify_center()
                    .rounded(px(11.0))
                    .border_curve(BorderCurve::Continuous)
                    .bg(badge_bg)
                    .child(icons::symbol_svg(icons::LAPTOP, 19.0, badge_fg)),
            )
            .child(
                vstack()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(
                        text(host_name)
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .letter_spacing(px(-0.2))
                            .text_color(ThemePalette::TEXT_PRIMARY)
                            .truncate(),
                    )
                    .child(
                        text(transport_detail)
                            .text_size(px(13.0))
                            .text_color(ThemePalette::TEXT_SECONDARY)
                            .truncate(),
                    ),
            )
            .child(
                hstack()
                    .gap(px(6.0))
                    .child(
                        view()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded(px(PILL_RADIUS_PT))
                            .bg(status_color),
                    )
                    .child(
                        text(status_text)
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color),
                    ),
            ),
    );

    if let Some(msg) = status_banner
        && !msg.trim().is_empty()
    {
        content = content.child(inset_divider()).child(
            hstack().w_full().px(px(16.0)).py(px(11.0)).child(
                text(msg.to_string())
                    .text_size(px(13.0))
                    .line_height(LineHeight::Multiple(1.35))
                    .text_color(ThemePalette::TEXT_SECONDARY),
            ),
        );
    }

    grouped_section("MACHINE", content)
}

fn about_rows(
    update_status: &UpdateStatus,
    installed_ver: &str,
    on_action: &ActionCallback,
) -> View {
    let ota_cb = Arc::clone(on_action);
    let mut app_rows = vstack().w_full().child(
        hstack()
            .w_full()
            .min_h(px(HIG_MIN_TAP_TARGET_PT))
            .px(px(16.0))
            .py(px(12.0))
            .justify_between()
            .child(
                text("Version")
                    .text_size(px(15.5))
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(
                text(installed_ver.to_string())
                    .text_size(px(15.0))
                    .text_color(ThemePalette::TEXT_SECONDARY),
            ),
    );
    let (ota_value, ota_detail, ota_color, ota_action) = match update_status {
        UpdateStatus::Unconfigured => return app_rows,
        UpdateStatus::Available { latest_version, .. } => (
            format!("Install v{latest_version}"),
            None,
            ThemePalette::STATUS_LIVE,
            Some(UiAction::InstallUpdate),
        ),
        UpdateStatus::Checking => (
            "Checking…".to_string(),
            None,
            ThemePalette::TEXT_TERTIARY,
            None,
        ),
        UpdateStatus::UpToDate { .. } => (
            "Up to Date".to_string(),
            None,
            ThemePalette::TEXT_SECONDARY,
            Some(UiAction::CheckForUpdate),
        ),
        UpdateStatus::Error(err) => (
            "Retry".to_string(),
            Some(err.clone()),
            ThemePalette::STATUS_AMBER,
            Some(UiAction::CheckForUpdate),
        ),
        UpdateStatus::Idle => (
            "Check".to_string(),
            None,
            ThemePalette::ACCENT_BLUE,
            Some(UiAction::CheckForUpdate),
        ),
    };

    app_rows = app_rows.child(inset_divider()).child(
        hstack()
            .w_full()
            .min_h(px(HIG_MIN_TAP_TARGET_PT))
            .px(px(16.0))
            .py(px(12.0))
            .justify_between()
            .cursor_pointer()
            .on_press(move || {
                if let Some(act) = &ota_action {
                    haptic(Haptic::Impact(HapticImpact::Light));
                    ota_cb(act.clone());
                }
            })
            .child(
                text("Software Update")
                    .text_size(px(15.5))
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(
                text(ota_value)
                    .text_size(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ota_color),
            ),
    );

    if let Some(detail) = ota_detail {
        app_rows = app_rows.child(
            hstack().w_full().px(px(16.0)).pb(px(12.0)).child(
                text(detail)
                    .text_size(px(12.5))
                    .text_color(ThemePalette::TEXT_TERTIARY),
            ),
        );
    }

    app_rows
}

/// App Version, OTA Update, and Disconnect section inside Settings & Hosts Sheet.
pub fn host_update_and_disconnect_section(
    host_label: &str,
    update_status: &UpdateStatus,
    installed_ver: &str,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let disconnect_cb = Arc::clone(on_action);
    let app_rows = about_rows(update_status, installed_ver, on_action);
    let mut stack = vstack()
        .w_full()
        .gap(px(20.0))
        .child(grouped_section("ABOUT", app_rows));

    if !host_label.is_empty() {
        stack = stack.child(
            hstack()
                .w_full()
                .min_h(px(48.0))
                .px(px(16.0))
                .py(px(12.0))
                .justify_center()
                .bg(ThemePalette::SURFACE_GROUPED_CARD)
                .rounded(px(16.0))
                .border_curve(BorderCurve::Continuous)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Notification(HapticNotification::Warning));
                    disconnect_cb(UiAction::DisconnectHost);
                    on_close();
                })
                .child(
                    text("Forget This Machine")
                        .text_size(px(15.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ThemePalette::STATUS_DANGER),
                ),
        );
    }
    stack
}

/// Progressive-disclosure manual pairing token section rendered inside Settings & Hosts Sheet.
pub fn manual_token_section(
    expanded: bool,
    token_value: impl IntoReactive<String>,
    read_token: Arc<dyn Fn() -> String + Send + Sync>,
    on_toggle_manual: Arc<dyn Fn() + Send + Sync>,
    on_action: &ActionCallback,
) -> View {
    let token_change_cb = Arc::clone(on_action);
    let connect_cb = Arc::clone(on_action);
    let chevron = if expanded {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };

    let mut card = vstack()
        .w_full()
        .bg(ThemePalette::SURFACE_GROUPED_CARD)
        .rounded(px(16.0))
        .border_curve(BorderCurve::Continuous)
        .overflow_hidden()
        .child(
            hstack()
                .w_full()
                .min_h(px(48.0))
                .px(px(16.0))
                .py(px(12.0))
                .justify_between()
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    on_toggle_manual();
                })
                .child(
                    text("Enter Pairing Code")
                        .text_size(px(15.5))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                )
                .child(icons::symbol_svg(
                    chevron,
                    14.0,
                    ThemePalette::TEXT_TERTIARY,
                )),
        );

    if expanded {
        card = card.child(inset_divider()).child(
            hstack()
                .w_full()
                .px(px(14.0))
                .py(px(12.0))
                .gap(px(HIG_CONTROL_GAP_PT))
                .child(
                    input()
                        .placeholder("Paste pairing code")
                        .masked(true)
                        .value(token_value)
                        .on_change(move |next: &str| {
                            token_change_cb(UiAction::UpdatePairingTokenDraft(next.to_owned()));
                        })
                        .flex_1()
                        .min_h(px(HIG_MIN_TAP_TARGET_PT))
                        .px(px(12.0))
                        .bg(ThemePalette::SURFACE_ELEVATED)
                        .text_color(ThemePalette::TEXT_PRIMARY)
                        .rounded(px(INNER_PREVIEW_RADIUS_PT))
                        .border_curve(BorderCurve::Continuous),
                )
                .child(pill_button(
                    "Connect",
                    None,
                    ThemePalette::ACTION_PRIMARY,
                    ThemePalette::TEXT_ON_ACCENT,
                    move || {
                        haptic(Haptic::Impact(HapticImpact::Medium));
                        connect_cb(UiAction::PairWithToken(read_token()));
                    },
                )),
        );
    }

    card
}

impl MobileUiState {
    // Include only action-relevant state in the sheet key. A new snapshot
    // timestamp must not dismiss the sheet, but stale controls must retire.
    pub(crate) fn action_menu(
        &self,
        path: &str,
    ) -> Option<(
        crate::ap_model::WorkstreamActivity,
        Option<crate::ap_model::DelegationControl>,
    )> {
        if !matches!(self.transport_state, TransportState::Connected { .. }) {
            return None;
        }
        self.snapshot
            .workstreams
            .iter()
            .find(|w| w.agent_path == path)
            .map(|w| (w.activity, w.delegation))
    }

    /// A new peer's handshake has no label yet. Keep the active peer's
    /// connection independent so its workstreams remain usable.
    pub(crate) fn pairing_action_state(&self) -> (String, TransportState) {
        if self.pairing_in_progress {
            (String::new(), TransportState::Connecting)
        } else {
            (self.host_label.clone(), self.transport_state.clone())
        }
    }
}

/// Reactive pairing / reconnect primary actions inside Settings & Hosts Sheet.
/// Disables taps while `TransportState::Connecting` so users never double-scan.
pub fn pairing_actions_section(
    host_label: &str,
    transport_state: &TransportState,
    on_action: &ActionCallback,
) -> View {
    let is_paired = !host_label.is_empty();
    let is_connecting = matches!(transport_state, TransportState::Connecting);
    let is_offline = is_paired
        && matches!(
            transport_state,
            TransportState::Offline { .. } | TransportState::Suspended { .. }
        );

    if is_connecting {
        let label = if is_paired {
            format!("Connecting to {host_label}…")
        } else {
            "Pairing…".to_string()
        };
        return hstack()
            .w_full()
            .min_h(px(50.0))
            .px(px(18.0))
            .py(px(10.0))
            .justify_center()
            .rounded(px(PILL_RADIUS_PT))
            .border_curve(BorderCurve::Continuous)
            .bg(ThemePalette::ACCENT_BLUE_TINT)
            .child(
                text(label)
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ThemePalette::ACCENT_BLUE)
                    .truncate(),
            );
    }

    let qr_cb = Arc::clone(on_action);
    let scan_label = if is_paired {
        "Scan Code to Add Machine"
    } else {
        "Scan QR Code"
    };
    let scan_btn = pill_button(
        scan_label,
        Some(icons::QR_CODE),
        if is_offline {
            ThemePalette::SURFACE_GROUPED_CARD
        } else {
            ThemePalette::ACTION_PRIMARY
        },
        if is_offline {
            ThemePalette::ACCENT_BLUE
        } else {
            ThemePalette::TEXT_ON_ACCENT
        },
        move || {
            haptic(Haptic::Impact(HapticImpact::Light));
            qr_cb(UiAction::PairViaQr);
        },
    )
    .w_full()
    .min_h(px(50.0));

    if is_offline {
        let reconnect_cb = Arc::clone(on_action);
        let reconnect_btn = pill_button(
            format!("Reconnect to {host_label}"),
            None,
            ThemePalette::ACTION_PRIMARY,
            ThemePalette::TEXT_ON_ACCENT,
            move || {
                haptic(Haptic::Impact(HapticImpact::Medium));
                reconnect_cb(UiAction::Refresh);
            },
        )
        .w_full()
        .min_h(px(50.0));
        return vstack()
            .w_full()
            .gap(px(10.0))
            .child(reconnect_btn)
            .child(scan_btn);
    }

    scan_btn
}

/// Native iOS Settings & Hosts Sheet (`Medium`/`Large` detents, grabber) accepting
/// reactive connection/pairing/manual-token/OTA slots so live status & updates refresh cleanly.
#[allow(
    clippy::too_many_arguments,
    reason = "sheet builder accepting reactive connection, pairing actions, manual token, and OTA slots plus insets and callbacks"
)]
pub fn host_settings_sheet_with_slots(
    connection_slot: impl IntoElement,
    pairing_slot: impl IntoElement,
    manual_token_slot: impl IntoElement,
    update_slot: impl IntoElement,
    insets: SafeAreaInsets,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let close_btn = Arc::clone(&on_close);

    let pairing_group = vstack()
        .w_full()
        .gap(px(10.0))
        .child(pairing_slot)
        .child(manual_token_slot);

    let body = vstack()
        .w_full()
        .gap(px(22.0))
        .pt(px(22.0))
        .pb(px(insets.bottom + 28.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header("Settings", None, move || close_btn()))
        .child(connection_slot)
        .child(pairing_group)
        .child(update_slot);

    modal()
        .presentation(ModalPresentation::PageSheet)
        .detents(vec![SheetDetent::Medium, SheetDetent::Large])
        .grabber(true)
        .close_on_swipe(true)
        .close_on_backdrop_press(true)
        .on_cancel(move || close_cancel())
        .child(
            vstack()
                .w_full()
                .h_full()
                .bg(ThemePalette::BG_GROUPED)
                .child(scroll().flex_1().w_full().child(body)),
        )
}

/// Pure snapshot-based constructor for Settings & Hosts Sheet (used in headless tests).
pub fn host_settings_sheet(
    state: &MobileUiState,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let conn = host_connection_section(
        &state.host_label,
        &state.transport_state,
        state.status_banner.as_deref(),
    );
    let (label, transport) = state.pairing_action_state();
    let pairing = pairing_actions_section(&label, &transport, on_action);
    let token_snapshot = state.pairing_token_draft.clone();
    let manual = manual_token_section(
        false,
        state.pairing_token_draft.clone(),
        Arc::new(move || token_snapshot.clone()),
        Arc::new(|| {}),
        on_action,
    );
    let update = host_update_and_disconnect_section(
        &state.host_label,
        &state.update_status,
        &state.installed_version,
        on_action,
        Arc::clone(&on_close),
    );
    host_settings_sheet_with_slots(conn, pairing, manual, update, insets, on_close)
}

fn diff_stats_label(diff: &str) -> String {
    let mut adds = 0usize;
    let mut dels = 0usize;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            adds += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            dels += 1;
        }
    }
    format!("+{adds} −{dels}")
}

/// Full-height native iOS Diff Sheet (`Large` detent, grabber) with unified green/red lines
/// and full-width International Klein Blue `Approve with Face ID`.
pub fn diff_evidence_sheet(
    card: &YieldCard,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let close_btn = Arc::clone(&on_close);

    let subtitle = card
        .diff_preview
        .as_deref()
        .map(|d| format!("{} · {}", diff_stats_label(d), card.agent_path))
        .unwrap_or_else(|| card.agent_path.clone());

    let mut body = vstack()
        .w_full()
        .gap(px(14.0))
        .pt(px(20.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header(
            card.title.clone(),
            Some(subtitle),
            move || close_btn(),
        ));

    if let Some(detail) = card
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && *d != card.title.trim())
    {
        body = body.child(
            text(detail.to_string())
                .text_size(px(14.5))
                .line_height(LineHeight::Multiple(1.42))
                .text_color(ThemePalette::TEXT_SECONDARY),
        );
    }

    if let Some(reason) = &card.reason {
        body = body.child(
            hstack()
                .w_full()
                .p(px(12.0))
                .bg(ThemePalette::STATUS_AMBER_TINT)
                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(
                    text(format!("Policy: {reason}"))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ThemePalette::STATUS_AMBER),
                ),
        );
    }

    if let Some(diff) = &card.diff_preview {
        let mut diff_lines = vstack().w_full().py(px(6.0));
        for line in diff.lines() {
            let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                (Some(ThemePalette::diff_add_bg()), ThemePalette::STATUS_LIVE)
            } else if line.starts_with('-') && !line.starts_with("---") {
                (
                    Some(ThemePalette::diff_del_bg()),
                    ThemePalette::STATUS_DANGER,
                )
            } else if line.starts_with("@@") {
                (None, ThemePalette::TEXT_TERTIARY)
            } else {
                (None, ThemePalette::TEXT_SECONDARY)
            };
            let mut row = hstack().w_full().px(px(12.0)).py(px(2.0)).child(
                text(line.to_string())
                    .text_size(px(12.0))
                    .font_family("Menlo")
                    .line_height(LineHeight::Multiple(1.5))
                    .text_color(fg),
            );
            if let Some(bg_color) = bg {
                row = row.bg(bg_color);
            }
            diff_lines = diff_lines.child(row);
        }

        body = body.child(
            scroll()
                .horizontal()
                .w_full()
                .bg(ThemePalette::SURFACE_CODE)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(diff_lines),
        );
    }

    let quick_answers = card.quick_answers();
    if !quick_answers.is_empty() {
        let mut actions = vstack().w_full().gap(px(HIG_CONTROL_GAP_PT));
        for choice in quick_answers {
            let cb = Arc::clone(on_action);
            let close_after = Arc::clone(&on_close);
            let agent_path = card.agent_path.clone();
            let request_id = card.id.clone();
            let review = card.review.clone();
            let answer = choice.clone();
            let is_reject = YieldCard::is_reject_choice(&choice);
            let label = if is_reject {
                "Decline".to_string()
            } else if card.requires_biometric && choice.eq_ignore_ascii_case("approve") {
                "Approve with Face ID".to_string()
            } else {
                capitalize_label(&choice)
            };
            let (bg, fg, icon_svg) = if is_reject {
                (
                    ThemePalette::SURFACE_ELEVATED,
                    ThemePalette::TEXT_SECONDARY,
                    None,
                )
            } else {
                (
                    ThemePalette::ACTION_PRIMARY,
                    ThemePalette::TEXT_ON_ACCENT,
                    card.requires_biometric.then_some(icons::FACE_ID),
                )
            };
            actions = actions.child(
                pill_button(label, icon_svg, bg, fg, move || {
                    haptic(Haptic::Notification(if is_reject {
                        HapticNotification::Warning
                    } else {
                        HapticNotification::Success
                    }));
                    cb(UiAction::ResolveYield {
                        review: review.clone(),
                        agent_path: agent_path.clone(),
                        request_id: request_id.clone(),
                        answer: answer.clone(),
                    });
                    close_after();
                })
                .w_full(),
            );
        }
        body = body.child(actions);
    }

    modal()
        .presentation(ModalPresentation::PageSheet)
        .detents(vec![SheetDetent::Large])
        .grabber(true)
        .close_on_swipe(true)
        .close_on_backdrop_press(true)
        .on_cancel(move || close_cancel())
        .child(
            vstack()
                .w_full()
                .h_full()
                .bg(ThemePalette::BG_CANVAS)
                .child(scroll().flex_1().w_full().child(body)),
        )
}

/// Show controls available on the current, live workstream.
pub fn workstream_actions_sheet(
    ws: &WorkstreamSummary,
    live: bool,
    on_recent: Arc<dyn Fn() + Send + Sync>,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let close_btn = Arc::clone(&on_close);

    let mut action_rows = vstack().w_full().child(
        hstack()
            .w_full()
            .min_h(px(HIG_MIN_TAP_TARGET_PT))
            .px(px(16.))
            .cursor_pointer()
            .on_press(move || on_recent())
            .child(
                text("Recent Messages")
                    .text_size(px(17.))
                    .text_color(ThemePalette::ACCENT_BLUE),
            ),
    );
    if !live {
        action_rows = vstack().w_full().px(px(16.)).py(px(14.)).child(
            text("Reconnect to manage this workstream.")
                .text_size(px(16.))
                .text_color(ThemePalette::TEXT_SECONDARY),
        );
    } else {
        if let Some(control) = ws.delegation
            && matches!(control.action, "takeover" | "handback")
        {
            let handback = control.action == "handback";
            let label = if handback { "Hand Back" } else { "Take Over" };
            let cb = Arc::clone(on_action);
            let close = Arc::clone(&on_close);
            let path = ws.agent_path.clone();
            action_rows = action_rows.child(inset_divider()).child(
                hstack()
                    .w_full()
                    .min_h(px(50.))
                    .px(px(16.))
                    .role(AccessibilityRole::Button)
                    .label(label)
                    .cursor_pointer()
                    .on_press(move || {
                        haptic(Haptic::Impact(HapticImpact::Medium));
                        cb(UiAction::ChangeDelegation {
                            agent_path: path.clone(),
                            control,
                        });
                        close();
                    })
                    .child(
                        text(label)
                            .text_size(px(17.))
                            .text_color(ThemePalette::ACCENT_BLUE),
                    ),
            );
        }
        if ws.activity == crate::ap_model::WorkstreamActivity::Running {
            let path = ws.agent_path.clone();
            let cb = Arc::clone(on_action);
            action_rows = action_rows.child(inset_divider()).child(
                hstack()
                    .w_full()
                    .min_h(px(50.))
                    .px(px(16.))
                    .role(AccessibilityRole::Button)
                    .label("Interrupt Run")
                    .cursor_pointer()
                    .on_press(move || {
                        haptic(Haptic::Notification(HapticNotification::Warning));
                        cb(UiAction::InterruptWorkstream {
                            agent_path: path.clone(),
                        });
                        on_close();
                    })
                    .child(
                        text("Interrupt Run")
                            .text_size(px(17.))
                            .text_color(ThemePalette::STATUS_DANGER),
                    ),
            );
        }
    }

    let body = vstack()
        .w_full()
        .gap(px(16.0))
        .pt(px(20.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header(ws.title.clone(), None, move || close_btn()))
        .child(grouped_section("ACTIONS", action_rows));

    modal()
        .presentation(ModalPresentation::PageSheet)
        .detents(vec![SheetDetent::Medium])
        .grabber(true)
        .close_on_swipe(true)
        .close_on_backdrop_press(true)
        .on_cancel(move || close_cancel())
        .child(
            vstack()
                .w_full()
                .h_full()
                .bg(ThemePalette::BG_GROUPED)
                .child(scroll().flex_1().w_full().child(body)),
        )
}

pub(crate) fn capitalize_label(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
