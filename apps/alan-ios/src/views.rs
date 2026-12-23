//! Thin `nsh` (`nsh-core` / `nsh-ui-sdk`) mobile HITE view layer for `apps/alan-ios`.
//!
//! Renders the three focused mobile screens:
//! 1. **Yield Triage Cards** (evidence/diff preview + FaceID-gated Approve / Reject)
//! 2. **Active Workstreams** (live progress, Guidance input, Interrupt / Takeover)
//! 3. **Quick Capture** (voice dictation + text composer + Personal/Workstream target selector)

use std::collections::BTreeMap;
use std::sync::Arc;

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::ap_model::{CaptureTarget, MobileSnapshot, WorkstreamSummary, YieldCard};
use crate::controller::{MobileTab, UiAction};
use crate::remote_client::TransportState;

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
}

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

/// Top connection and lease status bar showing truthful host reachability and Pair/Refresh control.
pub fn status_header(state: &MobileUiState, on_action: &ActionCallback) -> View {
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

    let mut header = vstack()
        .w_full()
        .gap(px(6.0))
        .px(px(16.0))
        .py(px(12.0))
        .bg(rgb(0x14161A))
        .child(
            hstack()
                .w_full()
                .justify_between()
                .child(text(host_title).text_color(rgb(0xF5F7FA)))
                .child(
                    hstack()
                        .gap(px(10.0))
                        .child(text(transport_badge).text_color(rgb(0x8FA3BF)))
                        .child(
                            hstack()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(rgb(0x1E293B))
                                .cursor_pointer()
                                .on_press(move || action_cb(primary_action.clone()))
                                .child(text(primary_label).text_color(rgb(0xE2E8F0))),
                        ),
                ),
        );
    if state.host_label.is_empty() {
        let token_cb = Arc::clone(on_action);
        let connect_cb = Arc::clone(on_action);
        let current_token = state.pairing_token_draft.clone();
        header = header.child(
            hstack()
                .w_full()
                .gap(px(8.0))
                .child(
                    input()
                        .placeholder("Paste alan-pair-v1:... token…")
                        .value(state.pairing_token_draft.clone())
                        .on_change(move |next: &str| {
                            token_cb(UiAction::UpdatePairingTokenDraft(next.to_owned()));
                        })
                        .flex_1()
                        .h(px(34.0))
                        .px(px(10.0))
                        .bg(rgb(0x0F1217))
                        .border_1()
                        .border_color(rgb(0x272B33))
                        .rounded(px(8.0)),
                )
                .child(
                    hstack()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x2563EB))
                        .cursor_pointer()
                        .on_press(move || {
                            connect_cb(UiAction::PairWithToken(current_token.clone()));
                        })
                        .child(text("Connect").text_color(rgb(0xFFFFFF))),
                ),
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
    on_action: &ActionCallback,
) -> View {
    let mut list = vstack().w_full().gap(px(12.0)).p(px(16.0));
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
        let quick_answers = card.quick_answers();
        if !quick_answers.is_empty() {
            let mut actions = hstack().gap(px(8.0));
            for choice in quick_answers {
                let cb = Arc::clone(on_action);
                let agent_path = card.agent_path.clone();
                let request_id = card.id.clone();
                let answer = choice.clone();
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
                        .cursor_pointer()
                        .on_press(move || {
                            cb(UiAction::ResolveYield {
                                agent_path: agent_path.clone(),
                                request_id: request_id.clone(),
                                answer: answer.clone(),
                            });
                        })
                        .child(text(choice).text_color(rgb(0xFFFFFF))),
                );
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
                    .gap(px(8.0))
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
                            .h(px(36.0))
                            .px(px(10.0))
                            .bg(rgb(0x0F1217))
                            .border_1()
                            .border_color(rgb(0x272B33))
                            .rounded(px(8.0)),
                    )
                    .child(
                        hstack()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(rgb(0x2563EB))
                            .cursor_pointer()
                            .on_press(move || {
                                submit_cb(UiAction::ResolveYield {
                                    agent_path: submit_agent.clone(),
                                    request_id: submit_req_id.clone(),
                                    answer: submit_answer.clone(),
                                });
                            })
                            .child(text("Submit").text_color(rgb(0xFFFFFF))),
                    ),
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
    on_action: &ActionCallback,
) -> View {
    let mut list = vstack().w_full().gap(px(12.0)).p(px(16.0));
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
            .gap(px(8.0))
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
                    .h(px(34.0))
                    .px(px(10.0))
                    .bg(rgb(0x0F1217))
                    .border_1()
                    .border_color(rgb(0x272B33))
                    .rounded(px(8.0)),
            )
            .child(
                hstack()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x272B33))
                    .cursor_pointer()
                    .on_press(move || {
                        guide_cb(UiAction::SteerWorkstream {
                            agent_path: guide_path.clone(),
                            guidance: guide_text.clone(),
                        });
                    })
                    .child(text("Guide").text_color(rgb(0xE2E8F0))),
            );

        let mut actions = hstack().gap(px(8.0)).child(
            hstack()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(rgb(0x4C1D24))
                .cursor_pointer()
                .on_press(move || {
                    interrupt_cb(UiAction::InterruptWorkstream {
                        agent_path: interrupt_path.clone(),
                    });
                })
                .child(text("Interrupt").text_color(rgb(0xFCA5A5))),
        );
        if ws.delegation.is_some_and(|d| d.action == "takeover") {
            let takeover_cb = Arc::clone(on_action);
            let takeover_path = ws.agent_path.clone();
            actions = actions.child(
                hstack()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x1E3A8A))
                    .cursor_pointer()
                    .on_press(move || {
                        takeover_cb(UiAction::TakeoverWorkstream {
                            agent_path: takeover_path.clone(),
                        });
                    })
                    .child(text("Takeover").text_color(rgb(0xBFDBFE))),
            );
        }

        let card = vstack()
            .w_full()
            .gap(px(8.0))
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
    on_action: &ActionCallback,
) -> View {
    let mut target_row = hstack().gap(px(8.0));
    for target in targets {
        let selected = selected_agent == Some(target.agent_path.as_str());
        let cb = Arc::clone(on_action);
        let agent_path = target.agent_path.clone();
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
                .cursor_pointer()
                .on_press(move || cb(UiAction::SelectCaptureTarget(agent_path.clone())))
                .child(text(target.label.clone()).text_color(rgb(0xF8FAFC))),
        );
    }

    let draft_cb = Arc::clone(on_action);
    let voice_cb = Arc::clone(on_action);
    let submit_cb = Arc::clone(on_action);

    vstack()
        .w_full()
        .gap(px(12.0))
        .p(px(16.0))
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
                .h(px(44.0))
                .px(px(12.0))
                .bg(rgb(0x1B1F27))
                .border_1()
                .border_color(rgb(0x272B33))
                .rounded(px(10.0)),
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
                        .cursor_pointer()
                        .on_press(move || voice_cb(UiAction::CaptureVoice))
                        .child(text("Voice").text_color(rgb(0xF8FAFC))),
                )
                .child(
                    hstack()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x2563EB))
                        .cursor_pointer()
                        .on_press(move || submit_cb(UiAction::SubmitCapture))
                        .child(text("Dispatch").text_color(rgb(0xFFFFFF))),
                ),
        )
}

/// Bottom mobile navigation tab bar for the 3 HITE screens.
pub fn tab_bar(active: MobileTab, on_action: &ActionCallback) -> View {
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
        let cb = Arc::clone(on_action);
        bar = bar.child(
            hstack()
                .px(px(12.0))
                .py(px(6.0))
                .cursor_pointer()
                .on_press(move || cb(UiAction::SelectTab(tab)))
                .child(text(label).text_color(if is_active {
                    rgb(0x60A5FA)
                } else {
                    rgb(0x94A3B8)
                })),
        );
    }
    bar
}
