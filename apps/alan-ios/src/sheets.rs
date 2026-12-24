//! Native iOS detent sheets (`UISheetPresentationController` via `nsh_core::element::modal`)
//! for progressive disclosure in `apps/alan-ios`:
//! 1. **Host & Settings Sheet** (`Medium`/`Large`): QR pairing, paste `alan-pair-v1:...` token,
//!    transport path details, OTA `Check Update` / `Install vX.Y.Z`, and Disconnect.
//! 2. **Diff / Evidence Sheet** (`Large`): full-height monospace diff/evidence viewer with
//!    horizontal scroll and thumb-zone Approve / Reject controls.
//! 3. **Workstream Detail Sheet** (`Medium`/`Large`): live output stream, Interrupt / Takeover
//!    controls, and a floating Liquid Glass steering capsule.

use std::sync::{Arc, Mutex};

use nsh_core::element::{input, modal};
use nsh_core::prelude::*;
use nsh_core::{GlassEffect, LineHeight};

use crate::ap_model::{WorkstreamActivity, WorkstreamSummary, YieldCard};
use crate::controller::UiAction;
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::theme::{
    CARD_PADDING_PT, CARD_RADIUS_PT, HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT,
    HIG_MIN_TAP_TARGET_PT, INNER_PREVIEW_RADIUS_PT, PILL_RADIUS_PT, ThemePalette, icons,
};
use crate::views::{ActionCallback, MobileUiState, SafeAreaInsets, pill_button, status_dot_color};

/// Which native iOS sheet (if any) is currently presented.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveSheet {
    #[default]
    None,
    /// Host connection, QR/token pairing, transport details, and OTA updates.
    HostSettings,
    /// Full-height diff/evidence sheet for a specific Yield card (`(agent_path, request_id)`).
    DiffEvidence {
        agent_path: String,
        request_id: String,
    },
    /// Workstream detail, live output, Interrupt/Takeover, and steering capsule.
    WorkstreamDetail { agent_path: String },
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
    let mut left = vstack().flex_1().gap(px(2.0)).child(
        text(title.into())
            .text_size(px(20.0))
            .font_weight(FontWeight::SEMIBOLD)
            .letter_spacing(px(-0.3))
            .text_color(ThemePalette::TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle {
        left = left.child(
            text(sub)
                .text_size(px(13.0))
                .text_color(ThemePalette::TEXT_SECONDARY),
        );
    }
    hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .child(left)
        .child(
            hstack()
                .min_w(px(HIG_MIN_TAP_TARGET_PT))
                .min_h(px(HIG_MIN_TAP_TARGET_PT))
                .px(px(14.0))
                .justify_center()
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::SURFACE_ELEVATED)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    on_close();
                })
                .child(
                    text("Done")
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ThemePalette::ACCENT_BLUE),
                ),
        )
}

fn section_card(title: &'static str, body: View) -> View {
    vstack()
        .w_full()
        .gap(px(8.0))
        .child(
            text(title)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(0.4))
                .text_color(ThemePalette::TEXT_TERTIARY),
        )
        .child(
            vstack()
                .w_full()
                .gap(px(12.0))
                .p(px(CARD_PADDING_PT))
                .bg(ThemePalette::SURFACE_CARD)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(CARD_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(body),
        )
}

/// Connection status card inside Host & Settings Sheet.
pub fn host_connection_section(
    host_label: &str,
    transport_state: &TransportState,
    status_banner: Option<&str>,
) -> View {
    let dot = status_dot_color(transport_state);
    let host_name = if host_label.is_empty() {
        "No Mac Paired".to_string()
    } else {
        host_label.to_string()
    };
    let transport_detail = match transport_state {
        TransportState::Connected { transport_path } => format!("Live · {transport_path}"),
        TransportState::Connecting => "Connecting over Iroh…".to_string(),
        TransportState::Suspended { lease_id } => format!("Suspended · lease {lease_id}"),
        TransportState::Offline { reason } => format!("Offline · {reason}"),
        TransportState::Disconnected => "Scan a QR code or paste a pairing token below".to_string(),
    };
    let mut conn_body = vstack().w_full().gap(px(8.0)).child(
        hstack()
            .w_full()
            .gap(px(10.0))
            .child(
                view()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(PILL_RADIUS_PT))
                    .bg(dot),
            )
            .child(
                vstack()
                    .flex_1()
                    .gap(px(2.0))
                    .child(
                        text(host_name)
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ThemePalette::TEXT_PRIMARY),
                    )
                    .child(
                        text(transport_detail)
                            .text_size(px(13.0))
                            .text_color(ThemePalette::TEXT_SECONDARY),
                    ),
            ),
    );
    if let Some(msg) = status_banner {
        conn_body = conn_body.child(
            text(msg.to_string())
                .text_size(px(13.0))
                .text_color(ThemePalette::TEXT_TERTIARY),
        );
    }
    section_card("CONNECTION", conn_body)
}

/// Software update & Disconnect section inside Host & Settings Sheet.
pub fn host_update_and_disconnect_section(
    host_label: &str,
    update_status: &UpdateStatus,
    installed_ver: &str,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let ota_cb = Arc::clone(on_action);
    let disconnect_cb = Arc::clone(on_action);
    let (ota_label, ota_subtitle, ota_bg, ota_fg, ota_action) = match update_status {
        UpdateStatus::Available { latest_version, .. } => (
            format!("Install v{latest_version}"),
            format!("New build v{latest_version} ready (current v{installed_ver})"),
            ThemePalette::STATUS_LIVE,
            ThemePalette::TEXT_ON_ACCENT,
            Some(UiAction::InstallUpdate),
        ),
        UpdateStatus::Checking => (
            "Checking…".to_string(),
            format!("Checking Tailscale OTA for v{installed_ver}…"),
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_TERTIARY,
            None,
        ),
        UpdateStatus::UpToDate { current_version } => (
            "Check Update".to_string(),
            format!("Up to date · Alan iOS v{current_version}"),
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_PRIMARY,
            Some(UiAction::CheckForUpdate),
        ),
        UpdateStatus::Error(err) => (
            "Retry Update Check".to_string(),
            format!("v{installed_ver} · {err}"),
            ThemePalette::STATUS_AMBER_TINT,
            ThemePalette::STATUS_AMBER,
            Some(UiAction::CheckForUpdate),
        ),
        UpdateStatus::Idle => (
            "Check Update".to_string(),
            format!("Installed · Alan iOS v{installed_ver}"),
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_PRIMARY,
            Some(UiAction::CheckForUpdate),
        ),
    };

    let mut stack = vstack().w_full().gap(px(16.0)).child(section_card(
        "SOFTWARE UPDATE",
        vstack()
            .w_full()
            .gap(px(10.0))
            .child(
                text(ota_subtitle)
                    .text_size(px(14.0))
                    .text_color(ThemePalette::TEXT_SECONDARY),
            )
            .child(pill_button(ota_label, None, ota_bg, ota_fg, move || {
                if let Some(act) = &ota_action {
                    haptic(Haptic::Impact(HapticImpact::Light));
                    ota_cb(act.clone());
                }
            })),
    ));

    if !host_label.is_empty() {
        stack = stack.child(pill_button(
            "Disconnect Paired Mac",
            None,
            ThemePalette::STATUS_DANGER_TINT,
            ThemePalette::STATUS_DANGER,
            move || {
                haptic(Haptic::Notification(HapticNotification::Warning));
                disconnect_cb(UiAction::DisconnectHost);
                on_close();
            },
        ));
    }
    stack
}

/// Native iOS Host & Settings Sheet (`Medium`/`Large` detents, grabber) accepting
/// reactive connection/OTA slots so live status & updates refresh without remounting the pairing input.
#[allow(
    clippy::too_many_arguments,
    reason = "sheet builder accepting reactive connection/OTA slots, pairing token value, insets, and callbacks"
)]
pub fn host_settings_sheet_with_slots(
    connection_slot: impl IntoElement,
    update_slot: impl IntoElement,
    token_value: impl IntoReactive<String>,
    initial_token: String,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let close_btn = Arc::clone(&on_close);
    let token_buf = Arc::new(Mutex::new(initial_token));
    let token_buf_change = Arc::clone(&token_buf);

    let qr_cb = Arc::clone(on_action);
    let token_change_cb = Arc::clone(on_action);
    let connect_cb = Arc::clone(on_action);

    let body = vstack()
        .w_full()
        .gap(px(16.0))
        .pt(px(20.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header(
            "Host & Settings",
            Some("Alan Anywhere over Iroh QUIC".to_string()),
            move || close_btn(),
        ))
        .child(connection_slot)
        .child(section_card(
            "PAIRING",
            vstack()
                .w_full()
                .gap(px(10.0))
                .child(
                    hstack()
                        .w_full()
                        .min_h(px(HIG_MIN_TAP_TARGET_PT))
                        .px(px(16.0))
                        .gap(px(8.0))
                        .justify_center()
                        .rounded(px(PILL_RADIUS_PT))
                        .border_curve(BorderCurve::Continuous)
                        .bg(ThemePalette::ACCENT_BLUE_TINT)
                        .cursor_pointer()
                        .on_press(move || {
                            haptic(Haptic::Impact(HapticImpact::Light));
                            qr_cb(UiAction::PairViaQr);
                        })
                        .child(icons::symbol_svg(
                            icons::QR_CODE,
                            17.0,
                            ThemePalette::ACCENT_BLUE,
                        ))
                        .child(
                            text("Scan Pairing QR Code")
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ThemePalette::ACCENT_BLUE),
                        ),
                )
                .child(
                    hstack()
                        .w_full()
                        .gap(px(HIG_CONTROL_GAP_PT))
                        .child(
                            input()
                                .placeholder("Paste alan-pair-v1:… token")
                                .value(token_value)
                                .on_change(move |next: &str| {
                                    *token_buf_change.lock().unwrap_or_else(|p| p.into_inner()) =
                                        next.to_owned();
                                    token_change_cb(UiAction::UpdatePairingTokenDraft(
                                        next.to_owned(),
                                    ));
                                })
                                .flex_1()
                                .min_h(px(HIG_MIN_TAP_TARGET_PT))
                                .px(px(14.0))
                                .bg(ThemePalette::SURFACE_ELEVATED)
                                .text_color(ThemePalette::TEXT_PRIMARY)
                                .border_1()
                                .border_color(ThemePalette::BORDER_HAIRLINE)
                                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                                .border_curve(BorderCurve::Continuous),
                        )
                        .child(pill_button(
                            "Connect",
                            None,
                            ThemePalette::ACCENT_BLUE,
                            ThemePalette::TEXT_ON_ACCENT,
                            move || {
                                haptic(Haptic::Impact(HapticImpact::Medium));
                                let tok =
                                    token_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                connect_cb(UiAction::PairWithToken(tok));
                            },
                        )),
                ),
        ))
        .child(update_slot);

    let content = vstack()
        .w_full()
        .h_full()
        .bg(ThemePalette::BG_CANVAS)
        .child(scroll().flex_1().w_full().child(body));

    modal()
        .presentation(ModalPresentation::PageSheet)
        .detents(vec![SheetDetent::Medium, SheetDetent::Large])
        .grabber(true)
        .close_on_swipe(true)
        .close_on_backdrop_press(true)
        .on_cancel(move || close_cancel())
        .child(content)
}

/// Pure snapshot-based constructor for Host & Settings Sheet (used in headless tests).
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
    let update = host_update_and_disconnect_section(
        &state.host_label,
        &state.update_status,
        &state.installed_version,
        on_action,
        Arc::clone(&on_close),
    );
    host_settings_sheet_with_slots(
        conn,
        update,
        state.pairing_token_draft.clone(),
        state.pairing_token_draft.clone(),
        insets,
        on_action,
        on_close,
    )
}

/// Full-height native iOS Diff / Evidence Sheet (`Large` detent, grabber).
pub fn diff_evidence_sheet(
    card: &YieldCard,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let close_btn = Arc::clone(&on_close);

    let mut body = vstack()
        .w_full()
        .gap(px(14.0))
        .pt(px(20.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header(
            card.title.clone(),
            Some(card.agent_path.clone()),
            move || close_btn(),
        ));

    if let Some(detail) = &card.detail {
        body = body.child(
            text(detail.clone())
                .text_size(px(15.0))
                .line_height(LineHeight::Multiple(1.4))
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
        body = body.child(
            scroll()
                .horizontal()
                .w_full()
                .p(px(14.0))
                .bg(ThemePalette::SURFACE_CODE)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(
                    text(diff.clone())
                        .text_size(px(13.0))
                        .font_family("Menlo")
                        .line_height(LineHeight::Multiple(1.45))
                        .text_color(ThemePalette::CODE_INK),
                ),
        );
    }

    let quick_answers = card.quick_answers();
    if !quick_answers.is_empty() {
        let mut actions = hstack().w_full().flex_wrap().gap(px(HIG_CONTROL_GAP_PT));
        for choice in quick_answers {
            let cb = Arc::clone(on_action);
            let close_after = Arc::clone(&on_close);
            let agent_path = card.agent_path.clone();
            let request_id = card.id.clone();
            let answer = choice.clone();
            let is_reject = YieldCard::is_reject_choice(&choice);
            let (bg, fg, icon_svg) = if is_reject {
                (
                    ThemePalette::STATUS_DANGER_TINT,
                    ThemePalette::STATUS_DANGER,
                    None,
                )
            } else {
                (
                    ThemePalette::ACCENT_BLUE,
                    ThemePalette::TEXT_ON_ACCENT,
                    card.requires_biometric.then_some(icons::FACE_ID),
                )
            };
            actions = actions.child(
                pill_button(capitalize_label(&choice), icon_svg, bg, fg, move || {
                    haptic(Haptic::Notification(if is_reject {
                        HapticNotification::Warning
                    } else {
                        HapticNotification::Success
                    }));
                    cb(UiAction::ResolveYield {
                        agent_path: agent_path.clone(),
                        request_id: request_id.clone(),
                        answer: answer.clone(),
                    });
                    close_after();
                })
                .flex_1(),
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

/// Live-updating body of the Workstream Detail Sheet (header, activity badge,
/// Interrupt/Takeover controls, and LIVE OUTPUT card).
pub fn workstream_detail_body(
    ws: &WorkstreamSummary,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let close_btn = Arc::clone(&on_close);
    let agent_path = ws.agent_path.clone();
    let interrupt_cb = Arc::clone(on_action);
    let interrupt_path = agent_path.clone();
    let (badge_label, badge_bg, badge_fg) = workstream_badge_style(ws);

    let output_text = if ws.new_output_delta.trim().is_empty() {
        "Listening for live output from this workstream…".to_string()
    } else {
        ws.new_output_delta.clone()
    };

    let mut controls = hstack()
        .w_full()
        .flex_wrap()
        .gap(px(HIG_CONTROL_GAP_PT))
        .child(
            pill_button(
                "Interrupt",
                None,
                ThemePalette::STATUS_DANGER_TINT,
                ThemePalette::STATUS_DANGER,
                move || {
                    haptic(Haptic::Notification(HapticNotification::Warning));
                    interrupt_cb(UiAction::InterruptWorkstream {
                        agent_path: interrupt_path.clone(),
                    });
                },
            )
            .flex_1(),
        );

    if ws.delegation.is_some_and(|d| d.action == "takeover") {
        let takeover_cb = Arc::clone(on_action);
        let takeover_path = agent_path;
        controls = controls.child(
            pill_button(
                "Takeover",
                None,
                ThemePalette::ACCENT_BLUE_TINT,
                ThemePalette::ACCENT_BLUE,
                move || {
                    haptic(Haptic::Impact(HapticImpact::Medium));
                    takeover_cb(UiAction::TakeoverWorkstream {
                        agent_path: takeover_path.clone(),
                    });
                },
            )
            .flex_1(),
        );
    }

    vstack()
        .w_full()
        .gap(px(14.0))
        .pt(px(20.0))
        .pb(px(16.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(sheet_header(
            ws.title.clone(),
            Some(ws.agent_path.clone()),
            move || close_btn(),
        ))
        .child(
            hstack().child(
                hstack()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(PILL_RADIUS_PT))
                    .border_curve(BorderCurve::Continuous)
                    .bg(badge_bg)
                    .child(
                        text(badge_label)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg),
                    ),
            ),
        )
        .child(controls)
        .child(section_card(
            "LIVE OUTPUT",
            vstack()
                .w_full()
                .p(px(12.0))
                .bg(ThemePalette::SURFACE_CODE)
                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(
                    text(output_text)
                        .text_size(px(13.0))
                        .font_family("Menlo")
                        .line_height(LineHeight::Multiple(1.45))
                        .text_color(ThemePalette::TEXT_SECONDARY),
                ),
        ))
}

/// Native iOS Workstream Detail Sheet (`Medium`/`Large` detents, grabber) accepting a
/// reactive body slot so live output, badge, and Takeover refresh while keeping the
/// floating Liquid Glass steering capsule mounted and focused.
#[allow(
    clippy::too_many_arguments,
    reason = "sheet builder accepting reactive body slot, agent path, reactive guidance value, insets, and callbacks"
)]
pub fn workstream_detail_sheet_with_body(
    body_slot: impl IntoElement,
    agent_path: String,
    guidance_value: impl IntoReactive<String>,
    initial_guidance: String,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let close_cancel = Arc::clone(&on_close);
    let guidance_buf = Arc::new(Mutex::new(initial_guidance));
    let guidance_buf_change = Arc::clone(&guidance_buf);

    let draft_cb = Arc::clone(on_action);
    let draft_path = agent_path.clone();
    let send_cb = Arc::clone(on_action);
    let send_path = agent_path;

    let steering_capsule = hstack()
        .w_full()
        .gap(px(HIG_CONTROL_GAP_PT))
        .p(px(6.0))
        .pl(px(14.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(22.0))
        .glass_effect(GlassEffect::Regular)
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .child(
            input()
                .placeholder("Steer this workstream…")
                .value(guidance_value)
                .on_change(move |next: &str| {
                    *guidance_buf_change
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = next.to_owned();
                    draft_cb(UiAction::UpdateGuidanceDraft {
                        agent_path: draft_path.clone(),
                        draft: next.to_owned(),
                    });
                })
                .flex_1()
                .min_h(px(HIG_MIN_TAP_TARGET_PT))
                .text_color(ThemePalette::TEXT_PRIMARY),
        )
        .child(
            hstack()
                .w(px(HIG_MIN_TAP_TARGET_PT))
                .h(px(HIG_MIN_TAP_TARGET_PT))
                .justify_center()
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::ACCENT_BLUE)
                .cursor_pointer()
                .on_press(move || {
                    let guidance = guidance_buf
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    if !guidance.trim().is_empty() {
                        haptic(Haptic::Impact(HapticImpact::Medium));
                        send_cb(UiAction::SteerWorkstream {
                            agent_path: send_path.clone(),
                            guidance,
                        });
                    }
                })
                .child(icons::symbol_svg(
                    icons::ARROW_UP,
                    18.0,
                    ThemePalette::TEXT_ON_ACCENT,
                )),
        );

    let bottom_bar = vstack()
        .w_full()
        .pt(px(8.0))
        .pb(px(insets.bottom + 12.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(steering_capsule);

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
                .bg(ThemePalette::BG_CANVAS)
                .child(scroll().flex_1().w_full().child(body_slot))
                .child(bottom_bar),
        )
}

/// Pure snapshot-based constructor for Workstream Detail Sheet (used in headless tests).
pub fn workstream_detail_sheet(
    ws: &WorkstreamSummary,
    initial_guidance: String,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let body = workstream_detail_body(ws, insets, on_action, Arc::clone(&on_close));
    workstream_detail_sheet_with_body(
        body,
        ws.agent_path.clone(),
        initial_guidance.clone(),
        initial_guidance,
        insets,
        on_action,
        on_close,
    )
}

pub(crate) fn workstream_badge_style(
    ws: &WorkstreamSummary,
) -> (&'static str, AdaptiveColor, AdaptiveColor) {
    if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
        (
            "Needs You",
            ThemePalette::STATUS_AMBER_TINT,
            ThemePalette::STATUS_AMBER,
        )
    } else if ws.activity == WorkstreamActivity::Running {
        (
            "Working",
            ThemePalette::STATUS_LIVE_TINT,
            ThemePalette::STATUS_LIVE,
        )
    } else {
        (
            "Idle",
            ThemePalette::SURFACE_ELEVATED,
            ThemePalette::TEXT_TERTIARY,
        )
    }
}

pub(crate) fn capitalize_label(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
