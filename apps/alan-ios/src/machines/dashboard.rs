use super::Worker;
use crate::{
    ap_model::WorkstreamActivity,
    controller::UiAction,
    remote_client::TransportState,
    views::{ActionCallback, MobileUiState, ThemePalette, hstack, vstack},
};
use nsh_core::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MachineRow {
    pub(crate) peer: String,
    pub(crate) label: String,
    pub(crate) status: &'static str,
    pub(crate) progress: Vec<(bool, String)>,
}

impl MachineRow {
    pub(super) fn from_state(state: &MobileUiState, live: &[Worker]) -> Option<Self> {
        let host = state.paired.as_ref()?;
        let mut label = host.host_label.clone();
        if live.iter().any(|w| {
            w.state.paired.as_ref().is_some_and(|other| {
                other.peer_id != host.peer_id && other.host_label == host.host_label
            })
        }) {
            label = format!(
                "{} · {}",
                host.peer_id.chars().take(8).collect::<String>(),
                label
            );
        }
        let status = match state.transport_state {
            TransportState::Connected { .. } => "Online",
            TransportState::Connecting => "Connecting",
            TransportState::Suspended { .. } => "Standby",
            _ => "Offline",
        };
        let mut progress = Vec::new();
        if matches!(state.transport_state, TransportState::Connected { .. }) {
            for ws in &state.snapshot.workstreams {
                let needs = ws.pending_yield_count > 0;
                let summary = if let Some(text) = &ws.external_progress {
                    text
                } else if needs {
                    "Needs you"
                } else if matches!(
                    ws.activity,
                    WorkstreamActivity::Running | WorkstreamActivity::Paused
                ) {
                    ws.activity.label()
                } else {
                    continue;
                };
                let cue = if needs && ws.external_progress.is_some() {
                    "Needs you · "
                } else {
                    ""
                };
                progress.push((
                    needs,
                    format!("{cue}#{} · {} · {}", ws.pid, summary, ws.title),
                ));
            }
        }
        Some(Self {
            peer: host.peer_id.clone(),
            label,
            status,
            progress,
        })
    }
}

/// The selected machine's full workstreams follow the summary. Never pass
/// another machine's agent paths to its detail or composer callbacks.
pub(crate) fn rows(
    mut list: View,
    machines: &[MachineRow],
    filter: bool,
    send: ActionCallback,
) -> View {
    if machines.is_empty() {
        return list;
    }
    let mut group = vstack().w_full().gap(px(5.));
    for (i, row) in machines.iter().enumerate() {
        let peer = row.peer.clone();
        let select = send.clone();
        let active = i == 0;
        let tint = if active {
            ThemePalette::ACCENT_BLUE
        } else {
            ThemePalette::TEXT_PRIMARY
        };
        let mut card = vstack()
            .w_full()
            .min_h(px(48.))
            .gap(px(5.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(15.))
            .bg(if active {
                ThemePalette::ACCENT_BLUE_TINT
            } else {
                ThemePalette::SURFACE_GROUPED_CARD
            })
            .child(
                hstack()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        text(if active {
                            format!("✓  {}", row.label)
                        } else {
                            row.label.clone()
                        })
                        .flex_1()
                        .truncate()
                        .text_size(px(15.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tint),
                    )
                    .child(text(row.status).text_size(px(13.)).text_color(
                        if row.status == "Online" {
                            ThemePalette::STATUS_LIVE
                        } else {
                            ThemePalette::TEXT_SECONDARY
                        },
                    )),
            );
        for (needs, line) in &row.progress {
            if !filter || *needs {
                card = card.child(
                    text(line.clone())
                        .text_size(px(13.))
                        .text_color(if *needs {
                            ThemePalette::STATUS_AMBER
                        } else {
                            ThemePalette::TEXT_SECONDARY
                        })
                        .truncate(),
                );
            }
        }
        if !active {
            card = card.cursor_pointer().on_press(move || {
                haptic(Haptic::Selection);
                select(UiAction::SelectMachine(peer.clone()));
            });
        }
        group = group.child(card);
    }
    list = list.child(group);
    list
}
