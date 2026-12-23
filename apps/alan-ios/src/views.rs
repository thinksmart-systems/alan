//! Thin `nsh` (`nsh-core` / `nsh-ui-sdk`) mobile HITE view layer for `apps/alan-ios`.
//!
//! Follows Apple Human Interface Guidelines (iOS):
//! - Respects device Safe Area Insets (Dynamic Island / status bar at top, Home Indicator at bottom).
//! - Enforces >= 44×44pt minimum touch targets and >= 8pt spacing on every interactive control.
//! - Anchors primary navigation (`Yields`, `Workstreams`, `Capture`) in an iOS thumb-zone
//!   bottom tab bar (>= 49pt tall) above the bottom safe area inset.
//! - Renders the three focused mobile screens inside a scrollable body:
//!   1. **Yield Triage Cards** (evidence/diff preview + FaceID-gated Approve / Reject)
//!   2. **Active Workstreams** (live progress, Guidance input, Interrupt / Takeover)
//!   3. **Quick Capture** (voice dictation + text composer + Personal/Workstream target selector)

use std::collections::BTreeMap;
use std::sync::Arc;

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::ap_model::{CaptureTarget, MobileSnapshot, WorkstreamSummary, YieldCard};
use crate::controller::{MobileTab, UiAction};
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;

/// Apple HIG minimum touch target dimension (44×44pt).
pub const HIG_MIN_TAP_TARGET_PT: f32 = 44.0;

/// Minimum spacing between adjacent interactive controls (pt).
pub const HIG_CONTROL_GAP_PT: f32 = 8.0;

/// Standard iOS horizontal content margin (pt).
pub const HIG_HORIZONTAL_MARGIN_PT: f32 = 16.0;

/// Standard iOS bottom tab bar interactive height above the bottom safe area (>= 49pt).
pub const HIG_TAB_BAR_HEIGHT_PT: f32 = 52.0;

/// Fallback top safe area inset on iOS (Dynamic Island / status bar) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_TOP_INSET_PT: f32 = 62.0;

/// Fallback bottom safe area inset on iOS (Home Indicator) before UIKit delivers insets.
pub const HIG_IOS_FALLBACK_BOTTOM_INSET_PT: f32 = 34.0;

/// Resolved safe-area insets in logical points applied around the root iOS shell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeAreaInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// Resolve effective safe-area insets from `nsh`'s reported [`EdgeInsets`].
///
/// On iOS (`is_ios == true`), uses UIKit's real insets when non-zero and falls back to
/// modern iPhone Dynamic Island / Home Indicator insets (`62pt` top, `34pt` bottom)
/// so interactive controls are never rendered underneath system chrome on first frame.
/// On non-iOS platforms (macOS preview / headless tests), preserves reported insets.
pub fn effective_safe_area_insets(reported: EdgeInsets, is_ios: bool) -> SafeAreaInsets {
    let top = reported.top.0.max(0.0);
    let right = reported.right.0.max(0.0);
    let bottom = reported.bottom.0.max(0.0);
    let left = reported.left.0.max(0.0);
    if is_ios {
        SafeAreaInsets {
            top: if top > 0.0 {
                top
            } else {
                HIG_IOS_FALLBACK_TOP_INSET_PT
            },
            right,
            bottom: if bottom > 0.0 {
                bottom
            } else {
                HIG_IOS_FALLBACK_BOTTOM_INSET_PT
            },
            left,
        }
    } else {
        SafeAreaInsets {
            top,
            right,
            bottom,
            left,
        }
    }
}

/// Callback invoked by thin NSH views whenever the user triggers an interactive mobile action.
pub type ActionCallback = Arc<dyn Fn(UiAction) + Send + Sync>;

/// Pure view model passed into the thin NSH root component.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MobileUiState {
    pub active_tab: MobileTab,
    pub host_label: String,
    pub transport_state: TransportState,
    pub focused_yield_id: Option<String>,
    pub snapshot: MobileSnapshot,
    pub pairing_token_draft: String,
    pub yield_drafts: BTreeMap<(String, String), String>,
    pub guidance_drafts: BTreeMap<String, String>,
    pub capture_draft: String,
    pub selected_capture_agent: Option<String>,
    pub status_banner: Option<String>,
    pub update_status: UpdateStatus,
}

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

/// HIG-compliant interactive button guaranteed to satisfy Apple's 44×44pt minimum hit target.
fn hig_button(
    label: impl Into<SharedString>,
    bg_color: Rgba,
    text_color: Rgba,
    on_press: impl Fn() + 'static,
) -> View {
    hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .px(px(16.0))
        .py(px(10.0))
        .justify_center()
        .rounded(px(10.0))
        .bg(bg_color)
        .cursor_pointer()
        .on_press(on_press)
        .child(text(label.into()).text_color(text_color))
}

/// Top connection and lease status bar showing truthful host reachability, Pair/Refresh,
/// and in-app OTA update check / install controls below the top safe area inset.
pub fn status_header(
    state: &MobileUiState,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
) -> View {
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
    let (primary_label, primary_action) = if state.host_label.is_empty() {
        ("Pair", UiAction::PairViaQr)
    } else {
        ("Refresh", UiAction::Refresh)
    };
    let action_cb = Arc::clone(on_action);

    let update_button = match &state.update_status {
        UpdateStatus::Available { latest_version, .. } => {
            let install_cb = Arc::clone(on_action);
            hig_button(
                format!("Install v{latest_version}"),
                rgb(0x15803D),
                rgb(0xFFFFFF),
                move || install_cb(UiAction::InstallUpdate),
            )
        }
        UpdateStatus::Checking => {
            let noop_cb = Arc::clone(on_action);
            hig_button("Checking…", rgb(0x1E293B), rgb(0x94A3B8), move || {
                let _ = &noop_cb;
            })
        }
        UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error(_) => {
            let check_cb = Arc::clone(on_action);
            hig_button("Check Update", rgb(0x1E293B), rgb(0xE2E8F0), move || {
                check_cb(UiAction::CheckForUpdate);
            })
        }
    };

    let mut header = vstack()
        .w_full()
        .gap(px(10.0))
        .pt(px(insets.top + 8.0))
        .pb(px(12.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .bg(rgb(0x14161A))
        .border_b_1()
        .border_color(rgb(0x272B33))
        .child(
            hstack()
                .w_full()
                .justify_between()
                .gap(px(HIG_CONTROL_GAP_PT))
                .child(text(host_title).text_color(rgb(0xF5F7FA)))
                .child(text(transport_badge).text_color(rgb(0x8FA3BF))),
        )
        .child(
            hstack()
                .w_full()
                .flex_wrap()
                .gap(px(HIG_CONTROL_GAP_PT))
                .child(hig_button(
                    primary_label,
                    rgb(0x1E293B),
                    rgb(0xE2E8F0),
                    move || action_cb(primary_action.clone()),
                ))
                .child(update_button),
        );

    if state.host_label.is_empty() {
        let token_cb = Arc::clone(on_action);
        let connect_cb = Arc::clone(on_action);
        let current_token = state.pairing_token_draft.clone();
        header = header.child(
            hstack()
                .w_full()
                .gap(px(HIG_CONTROL_GAP_PT))
                .child(
                    input()
                        .placeholder("Paste alan-pair-v1:... token…")
                        .value(state.pairing_token_draft.clone())
                        .on_change(move |next: &str| {
                            token_cb(UiAction::UpdatePairingTokenDraft(next.to_owned()));
                        })
                        .flex_1()
                        .h(px(HIG_MIN_TAP_TARGET_PT))
                        .px(px(12.0))
                        .bg(rgb(0x0F1217))
                        .border_1()
                        .border_color(rgb(0x272B33))
                        .rounded(px(10.0)),
                )
                .child(hig_button(
                    "Connect",
                    rgb(0x2563EB),
                    rgb(0xFFFFFF),
                    move || {
                        connect_cb(UiAction::PairWithToken(current_token.clone()));
                    },
                )),
        );
    }
    if let Some(banner) = &state.status_banner {
        header = header.child(text(banner.clone()).text_color(rgb(0x94A3B8)));
    }
    header
}

/// Screen 1: Yield Triage Cards with bounded diff/evidence previews, structured choices,
/// free-text response inputs, and FaceID badges.
pub fn yields_view(
    yields: &[YieldCard],
    focused_yield_id: Option<&str>,
    yield_drafts: &BTreeMap<(String, String), String>,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
) -> View {
    let mut list = vstack()
        .w_full()
        .gap(px(12.0))
        .py(px(16.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT));
    if yields.is_empty() {
        return list.child(
            text("No pending Yields. Your Workstreams are clear.").text_color(rgb(0x94A3B8)),
        );
    }

    for card in yields {
        let is_focused = focused_yield_id
            .is_some_and(|target| crate::controller::yield_matches_focus(card, target));
        let border_color = if is_focused {
            rgb(0x3B82F6)
        } else {
            rgb(0x272B33)
        };
        let mut container = vstack()
            .w_full()
            .gap(px(10.0))
            .p(px(14.0))
            .bg(rgb(0x1B1F27))
            .border_1()
            .border_color(border_color)
            .rounded(px(12.0))
            .child(
                hstack()
                    .w_full()
                    .justify_between()
                    .gap(px(HIG_CONTROL_GAP_PT))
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
        let quick_answers = card.quick_answers();
        if !quick_answers.is_empty() {
            let mut actions = hstack().w_full().flex_wrap().gap(px(HIG_CONTROL_GAP_PT));
            for choice in quick_answers {
                let cb = Arc::clone(on_action);
                let agent_path = card.agent_path.clone();
                let request_id = card.id.clone();
                let answer = choice.clone();
                let bg = if YieldCard::is_reject_choice(&choice) {
                    rgb(0x3F1D24)
                } else {
                    rgb(0x1D4ED8)
                };
                actions = actions.child(hig_button(choice, bg, rgb(0xFFFFFF), move || {
                    cb(UiAction::ResolveYield {
                        agent_path: agent_path.clone(),
                        request_id: request_id.clone(),
                        answer: answer.clone(),
                    });
                }));
            }
            container = container.child(actions);
        }
        if !card.answerable_here() {
            container = container.child(
                text("Multi-field structured form — answer on your paired Mac.")
                    .text_color(rgb(0x94A3B8)),
            );
        } else if card.accepts_free_text() {
            let draft_key = (card.agent_path.clone(), card.id.clone());
            let current_draft = yield_drafts.get(&draft_key).cloned().unwrap_or_default();
            let draft_cb = Arc::clone(on_action);
            let draft_agent = card.agent_path.clone();
            let draft_req_id = card.id.clone();
            let submit_cb = Arc::clone(on_action);
            let submit_agent = card.agent_path.clone();
            let submit_req_id = card.id.clone();
            let submit_answer = current_draft.clone();
            container = container.child(
                hstack()
                    .w_full()
                    .gap(px(HIG_CONTROL_GAP_PT))
                    .child(
                        input()
                            .placeholder("Type your answer…")
                            .value(current_draft)
                            .on_change(move |next: &str| {
                                draft_cb(UiAction::UpdateYieldDraft {
                                    agent_path: draft_agent.clone(),
                                    request_id: draft_req_id.clone(),
                                    draft: next.to_owned(),
                                });
                            })
                            .flex_1()
                            .h(px(HIG_MIN_TAP_TARGET_PT))
                            .px(px(12.0))
                            .bg(rgb(0x0F1217))
                            .border_1()
                            .border_color(rgb(0x272B33))
                            .rounded(px(10.0)),
                    )
                    .child(hig_button(
                        "Submit",
                        rgb(0x2563EB),
                        rgb(0xFFFFFF),
                        move || {
                            submit_cb(UiAction::ResolveYield {
                                agent_path: submit_agent.clone(),
                                request_id: submit_req_id.clone(),
                                answer: submit_answer.clone(),
                            });
                        },
                    )),
            );
        }
        list = list.child(container);
    }
    list
}

/// Screen 2: Active Workstreams with live progress, editable Guidance input, and Interrupt/Takeover.
pub fn workstreams_view(
    workstreams: &[WorkstreamSummary],
    guidance_drafts: &BTreeMap<String, String>,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
) -> View {
    let mut list = vstack()
        .w_full()
        .gap(px(12.0))
        .py(px(16.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT));
    if workstreams.is_empty() {
        return list
            .child(text("No active Workstreams on the paired Mac.").text_color(rgb(0x94A3B8)));
    }
    for ws in workstreams {
        let current_guidance = guidance_drafts
            .get(&ws.agent_path)
            .cloned()
            .unwrap_or_default();
        let draft_cb = Arc::clone(on_action);
        let draft_path = ws.agent_path.clone();
        let guide_cb = Arc::clone(on_action);
        let guide_path = ws.agent_path.clone();
        let guide_text = current_guidance.clone();
        let interrupt_cb = Arc::clone(on_action);
        let interrupt_path = ws.agent_path.clone();

        let guidance_row = hstack()
            .w_full()
            .gap(px(HIG_CONTROL_GAP_PT))
            .child(
                input()
                    .placeholder("Steer this Workstream…")
                    .value(current_guidance)
                    .on_change(move |next: &str| {
                        draft_cb(UiAction::UpdateGuidanceDraft {
                            agent_path: draft_path.clone(),
                            draft: next.to_owned(),
                        });
                    })
                    .flex_1()
                    .h(px(HIG_MIN_TAP_TARGET_PT))
                    .px(px(12.0))
                    .bg(rgb(0x0F1217))
                    .border_1()
                    .border_color(rgb(0x272B33))
                    .rounded(px(10.0)),
            )
            .child(hig_button(
                "Guide",
                rgb(0x272B33),
                rgb(0xE2E8F0),
                move || {
                    guide_cb(UiAction::SteerWorkstream {
                        agent_path: guide_path.clone(),
                        guidance: guide_text.clone(),
                    });
                },
            ));

        let mut actions = hstack()
            .w_full()
            .flex_wrap()
            .gap(px(HIG_CONTROL_GAP_PT))
            .child(hig_button(
                "Interrupt",
                rgb(0x4C1D24),
                rgb(0xFCA5A5),
                move || {
                    interrupt_cb(UiAction::InterruptWorkstream {
                        agent_path: interrupt_path.clone(),
                    });
                },
            ));
        if ws.delegation.is_some_and(|d| d.action == "takeover") {
            let takeover_cb = Arc::clone(on_action);
            let takeover_path = ws.agent_path.clone();
            actions = actions.child(hig_button(
                "Takeover",
                rgb(0x1E3A8A),
                rgb(0xBFDBFE),
                move || {
                    takeover_cb(UiAction::TakeoverWorkstream {
                        agent_path: takeover_path.clone(),
                    });
                },
            ));
        }

        let card = vstack()
            .w_full()
            .gap(px(10.0))
            .p(px(14.0))
            .bg(rgb(0x1B1F27))
            .rounded(px(12.0))
            .child(
                hstack()
                    .w_full()
                    .justify_between()
                    .gap(px(HIG_CONTROL_GAP_PT))
                    .child(text(ws.title.clone()).text_color(rgb(0xF8FAFC)))
                    .child(text(ws.activity.label()).text_color(rgb(0x38BDF8))),
            )
            .child(guidance_row)
            .child(actions);
        list = list.child(card);
    }
    list
}

/// Screen 3: Quick Capture voice/text composer with Personal / Workstream target selector.
pub fn capture_view(
    targets: &[CaptureTarget],
    selected_agent: Option<&str>,
    draft: &str,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
) -> View {
    let mut target_row = hstack().w_full().flex_wrap().gap(px(HIG_CONTROL_GAP_PT));
    for target in targets {
        let selected = selected_agent == Some(target.agent_path.as_str());
        let cb = Arc::clone(on_action);
        let agent_path = target.agent_path.clone();
        let bg = if selected {
            rgb(0x2563EB)
        } else {
            rgb(0x1F242D)
        };
        target_row = target_row.child(
            hig_button(target.label.clone(), bg, rgb(0xF8FAFC), move || {
                cb(UiAction::SelectCaptureTarget(agent_path.clone()));
            })
            .rounded(px(22.0)),
        );
    }

    let draft_cb = Arc::clone(on_action);
    let voice_cb = Arc::clone(on_action);
    let submit_cb = Arc::clone(on_action);

    vstack()
        .w_full()
        .gap(px(12.0))
        .py(px(16.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(text("Quick Capture").text_color(rgb(0xF8FAFC)))
        .child(target_row)
        .child(
            input()
                .placeholder("Dictate or type a task…")
                .value(draft.to_string())
                .on_change(move |next: &str| {
                    draft_cb(UiAction::UpdateCaptureDraft(next.to_owned()));
                })
                .w_full()
                .h(px(HIG_MIN_TAP_TARGET_PT))
                .px(px(12.0))
                .bg(rgb(0x1B1F27))
                .border_1()
                .border_color(rgb(0x272B33))
                .rounded(px(10.0)),
        )
        .child(
            hstack()
                .w_full()
                .gap(px(10.0))
                .child(
                    hig_button("Voice", rgb(0x272B33), rgb(0xF8FAFC), move || {
                        voice_cb(UiAction::CaptureVoice);
                    })
                    .flex_1(),
                )
                .child(
                    hig_button("Dispatch", rgb(0x2563EB), rgb(0xFFFFFF), move || {
                        submit_cb(UiAction::SubmitCapture);
                    })
                    .flex_1(),
                ),
        )
}

/// Bottom mobile navigation tab bar for the 3 HITE screens, sitting above the bottom safe area.
pub fn tab_bar(active: MobileTab, insets: SafeAreaInsets, on_action: &ActionCallback) -> View {
    let tabs = [
        (MobileTab::Yields, "Yields"),
        (MobileTab::Workstreams, "Workstreams"),
        (MobileTab::Capture, "Capture"),
    ];
    let mut bar = hstack()
        .w_full()
        .gap(px(HIG_CONTROL_GAP_PT))
        .pt(px(6.0))
        .pb(px(insets.bottom + 6.0))
        .pl(px(insets.left + 8.0))
        .pr(px(insets.right + 8.0))
        .border_t_1()
        .border_color(rgb(0x272B33))
        .bg(rgb(0x14161A));
    for (tab, label) in tabs {
        let is_active = tab == active;
        let cb = Arc::clone(on_action);
        let mut item = hstack()
            .flex_1()
            .min_w(px(HIG_MIN_TAP_TARGET_PT))
            .min_h(px(HIG_TAB_BAR_HEIGHT_PT))
            .justify_center()
            .rounded(px(10.0))
            .cursor_pointer()
            .on_press(move || cb(UiAction::SelectTab(tab)))
            .child(text(label).text_color(if is_active {
                rgb(0x60A5FA)
            } else {
                rgb(0x94A3B8)
            }));
        if is_active {
            item = item.bg(rgb(0x1E293B));
        }
        bar = bar.child(item);
    }
    bar
}
