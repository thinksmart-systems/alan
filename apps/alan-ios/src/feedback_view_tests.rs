//! Render the real detail scroll content without a native window. NSH runs its
//! layout engine with approximate text metrics, not the device's font shaper.

use std::collections::BTreeSet;
use std::sync::Arc;

use nsh_core::geometry::size;
use nsh_core::prelude::*;
use nsh_core::{Measurement, MountItem};
use nsh_ui_sdk::AgentCoreHarness;

use crate::ap_model::{MessageStatus, TapeEntry, WorkstreamActivity, WorkstreamSummary};
use crate::mascot;
use crate::remote_client::TransportState;
use crate::views::{
    DETAIL_BOTTOM_CLEARANCE_PT, HIG_HORIZONTAL_MARGIN_PT, detail_top_clearance,
    detail_with_evidence, effective_safe_area_insets,
};

const WIDTH: f32 = 320.0;
const HEIGHT: f32 = 640.0;
const BODY: &str = "请整理一下最近两天已经完成的验收结果，并解释接下来需要处理哪些问题、如何回归验证，以及切换网络时怎样确认消息已经送达。";

fn render(
    transport: TransportState,
    no_model: bool,
    tape: Vec<TapeEntry>,
) -> Vec<(String, Measurement)> {
    render_with_observation(transport, no_model, tape, None, None)
}

fn render_with_observation(
    transport: TransportState,
    no_model: bool,
    tape: Vec<TapeEntry>,
    observation: Option<alan_agent_protocol::continuity::Observation>,
    external_progress: Option<String>,
) -> Vec<(String, Measurement)> {
    let live = matches!(transport, TransportState::Connected { .. });
    let ws = WorkstreamSummary {
        pid: 8,
        agent_path: "/agent/8".into(),
        title: "Alan".into(),
        title_source: crate::ap_model::TitleSource::Root,
        no_model,
        activity: WorkstreamActivity::Idle,
        external_progress,
        delegation: None,
        continuity: observation.map(|obs| (obs, Some(vec![]))),
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let insets = effective_safe_area_insets(EdgeInsets::default(), true);
    let status = mascot::detail_status(&ws, false, &transport, 0);
    // AgentCoreHarness commits once while mounting. Reveal the real content
    // on the next frame, when we can inspect every mounted text node.
    let mut harness = AgentCoreHarness::mount(move || {
        let visible = signal(false);
        on_host_event("render-detail", move |_| visible.set(true));
        let content = when(
            move || visible.get(),
            move || {
                detail_with_evidence(
                    &ws,
                    None,
                    &tape,
                    &BTreeSet::new(),
                    status,
                    insets,
                    Arc::new(|_| {}),
                    live,
                    Some(Box::new(|| {})),
                )
            },
        );
        view()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .child(scroll().flex_1().w_full().child(content))
    });
    let core = harness.core_mut();
    core.set_viewport(size(px(WIDTH), px(HEIGHT)));
    core.host_event("render-detail", &serde_json::Value::Null);
    core.commit()
        .unwrap()
        .items
        .into_iter()
        .filter_map(|item| {
            let MountItem::Text { id, text, .. } = item else {
                return None;
            };
            let m = core.measure(id).unwrap();
            let (width, height) = (m.frame.size.width.0, m.frame.size.height.0);
            assert!(
                width > 0.
                    && height > 0.
                    && m.page.x.0 >= HIG_HORIZONTAL_MARGIN_PT - 0.5
                    && m.page.x.0 + width <= WIDTH - HIG_HORIZONTAL_MARGIN_PT + 0.5
                    && m.page.y.0 >= detail_top_clearance(insets) - 0.5
                    && m.page.y.0 + height
                        <= HEIGHT - insets.bottom - DETAIL_BOTTOM_CLEARANCE_PT + 0.5,
                "{}: {m:?}",
                text.text
            );
            Some((text.text.clone(), m))
        })
        .collect()
}

fn connected() -> TransportState {
    TransportState::Connected {
        transport_path: "relay".into(),
    }
}

#[test]
fn narrow_detail_wraps_chinese_and_keeps_receipts_below_the_message() {
    for (status, label) in [
        (
            MessageStatus::submitted("fixture", Some(0), false),
            "Waiting for a reply",
        ),
        (
            MessageStatus::submitted("fixture", None, true),
            "Delivery unconfirmed",
        ),
        (MessageStatus::Unknown, "Reply status unavailable"),
        (MessageStatus::Cancelled, "Request cancelled"),
        (MessageStatus::Complete, "Completed"),
        (MessageStatus::Failed, "Request failed"),
        (
            MessageStatus::MissedTurn,
            "Not delivered to the current turn",
        ),
        (MessageStatus::NoModel, "No model was available"),
    ] {
        let texts = render(
            connected(),
            false,
            vec![TapeEntry::User {
                text: BODY.into(),
                status,
            }],
        );
        let body = texts.iter().find(|(s, _)| s == BODY).unwrap().1;
        let receipt = texts.iter().find(|(s, _)| s.contains(label)).unwrap().1;
        assert!(body.frame.size.height.0 > 30.0, "{texts:?}");
        assert!(
            receipt.page.y.0 >= body.page.y.0 + body.frame.size.height.0,
            "{texts:?}"
        );
    }
}

#[test]
fn missing_model_in_empty_detail_displays_an_actionable_hint() {
    let texts = render(connected(), true, vec![]);
    assert!(
        texts.iter().any(|(s, _)| s.contains("Set up a model")),
        "{texts:?}"
    );
}

#[test]
fn offline_empty_detail_displays_offline_instead_of_connected() {
    let texts = render(
        TransportState::Offline {
            reason: "lost connection".into(),
        },
        false,
        vec![],
    );
    assert!(
        texts.iter().any(|(s, _)| s.contains("offline")),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|(s, _)| s.contains("Connected")),
        "{texts:?}"
    );
}

#[test]
fn narrow_detail_shows_four_answers_and_retires_live_evidence_offline() {
    let mut doc = serde_json::json!({"version":1,"runtime":{"boot_id":"host","pid":8,"mounts":1,
        "backend":"local","recovered":true,"scope":"bound-project","recording":"one"},
        "stream":"Review","activity":"idle","completed":1,"failed":0,"unresolved":0,
        "uncertain":0,"last_action":5,"last_tool":"read_file","has_work":true,
        "observed_at":1,"pending":[],"artifacts":"matching_pass"});
    let copy = |transport, doc: &serde_json::Value| {
        let observation = alan_agent_protocol::continuity::Observation::parse(
            &serde_json::to_vec(doc).unwrap(),
            "host",
            "/agent/8",
        )
        .unwrap();
        render_with_observation(transport, false, vec![], Some(observation), None)
            .into_iter()
            .map(|(s, _)| s)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let online = copy(connected(), &doc);
    for expected in [
        "Activity",
        "Environment",
        "Results",
        "Decisions",
        "Inspect evidence",
        "still match",
        "Tool outcome evidence incomplete",
        "No pending",
    ] {
        assert!(online.contains(expected), "{online}");
    }
    for state in [TransportState::Disconnected, TransportState::Connecting] {
        let offline = copy(state, &doc);
        assert!(offline.contains("outcomes unverified"), "{offline}");
        assert!(
            offline.contains("last seen") && offline.contains("Reconnect"),
            "{offline}"
        );
        for stale in ["Inspect evidence", "still match", "No pending"] {
            assert!(!offline.contains(stale), "{offline}");
        }
    }
    doc["uncertain"] = serde_json::json!(1);
    let offline = copy(TransportState::Disconnected, &doc);
    assert!(
        offline.contains("Check receipts before retrying"),
        "{offline}"
    );
    assert!(!offline.contains("still match"), "{offline}");
}

#[test]
fn live_detail_shows_delegated_progress_and_drops_it_while_reconnecting() {
    let labels = |transport| {
        render_with_observation(
            transport,
            false,
            vec![],
            None,
            Some("Codex · 双机进度同步验证".into()),
        )
        .into_iter()
        .map(|(text, _)| text)
        .collect::<Vec<_>>()
        .join(" ")
    };
    let live = labels(connected());
    assert!(
        live.contains("External · Codex · 双机进度同步验证"),
        "{live}"
    );
    assert!(!live.contains("Ask Alan"), "{live}");
    assert!(!labels(TransportState::Connecting).contains("Codex"));
}

#[test]
fn pairing_targets_remain_in_place_when_a_machine_reconnects() {
    use crate::{
        sheets::*,
        views::{ActionCallback, MobileUiState},
    };
    let reason = "Host did not respond in time. Make sure the machine is awake.";
    let mut positions = Vec::new();
    for transport_state in [
        TransportState::Connected {
            transport_path: "direct".into(),
        },
        TransportState::Connecting,
        TransportState::Offline {
            reason: reason.into(),
        },
    ] {
        let offline = matches!(transport_state, TransportState::Offline { .. });
        let state = MobileUiState {
            transport_state,
            host_label: "Morris Mac".into(),
            ..Default::default()
        };
        let mut harness = AgentCoreHarness::mount(move || {
            let shown = signal(false);
            on_host_event("settings", move |_| shown.set(true));
            when(
                move || shown.get(),
                move || {
                    let cb: ActionCallback = Arc::new(|_| {});
                    settings_body(
                        host_connection_section(
                            &state.host_label,
                            &state.transport_state,
                            None,
                            &cb,
                        ),
                        pairing_actions_section(state.pairing_action_state(), &cb),
                        manual_token_section(
                            false,
                            String::new(),
                            Arc::new(String::new),
                            Arc::new(|| {}),
                            &cb,
                        ),
                        view(),
                        effective_safe_area_insets(EdgeInsets::default(), true),
                        Arc::new(|| {}),
                    )
                },
            )
        });
        let core = harness.core_mut();
        core.set_viewport(size(px(WIDTH), px(HEIGHT)));
        core.host_event("settings", &serde_json::Value::Null);
        let mut labels = std::collections::BTreeMap::new();
        for item in core.commit().unwrap().items {
            if let MountItem::Text { id, text, .. } = item {
                labels.insert(text.text.to_string(), core.measure(id).unwrap());
            }
        }
        assert_eq!(labels.contains_key("Reconnect"), offline);
        if offline {
            assert!(labels[reason].frame.size.height.0 > 28.);
        }
        positions.push(
            ["Scan Code to Add Machine", "Enter Pairing Code"].map(|label| labels[label].page.y.0),
        );
    }
    assert_eq!(positions[0], positions[1]);
    assert_eq!(positions[1], positions[2]);
}
