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
    effective_safe_area_insets, workstream_detail_tape_view_with_status,
};

const WIDTH: f32 = 320.0;
const HEIGHT: f32 = 640.0;
const BODY: &str = "请整理一下最近两天已经完成的验收结果，并解释接下来需要处理哪些问题、如何回归验证，以及切换网络时怎样确认消息已经送达。";

fn render(
    transport: TransportState,
    no_model: bool,
    tape: Vec<TapeEntry>,
) -> Vec<(String, Measurement)> {
    let ws = WorkstreamSummary {
        pid: 8,
        agent_path: "/agent/8".into(),
        title: "Alan".into(),
        title_source: crate::ap_model::TitleSource::Root,
        no_model,
        activity: WorkstreamActivity::Idle,
        external_progress: None,
        delegation: None,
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
                workstream_detail_tape_view_with_status(
                    &ws,
                    None,
                    &tape,
                    &BTreeSet::new(),
                    status,
                    insets,
                    Arc::new(|_| {}),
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
