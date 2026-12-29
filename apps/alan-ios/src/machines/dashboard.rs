use super::Worker;
use crate::{
    ap_model::{TitleSource, WorkstreamActivity, WorkstreamSummary},
    controller::UiAction,
    remote_client::TransportState,
    views::{ActionCallback, MobileUiState, ThemePalette, hstack, vstack},
};
use nsh_core::{LineHeight, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MachineStatus {
    Online,
    Connecting,
    Standby,
    Offline,
}

impl MachineStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::Connecting => "Connecting",
            Self::Standby => "Standby",
            Self::Offline => "Offline",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MachineRow {
    pub(crate) peer: String,
    pub(crate) label: String,
    pub(crate) status: MachineStatus,
    pub(crate) progress: Vec<(bool, String)>,
}

pub(crate) fn row_title(ws: &WorkstreamSummary, peers: &[WorkstreamSummary]) -> String {
    if ws.title_source != TitleSource::Root
        && peers
            .iter()
            .any(|other| other.pid != ws.pid && other.title == ws.title)
    {
        format!("#{} · {}", ws.pid, ws.title)
    } else {
        ws.title.clone()
    }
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
            TransportState::Connected { .. } => MachineStatus::Online,
            TransportState::Connecting => MachineStatus::Connecting,
            TransportState::Suspended { .. } => MachineStatus::Standby,
            _ => MachineStatus::Offline,
        };
        let mut progress = Vec::new();
        if status == MachineStatus::Online {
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
                    format!(
                        "{cue}{} · {summary}",
                        row_title(ws, &state.snapshot.workstreams)
                    ),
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
    let mut group = vstack().w_full().gap(px(8.));
    for (i, row) in machines.iter().enumerate() {
        let peer = row.peer.clone();
        let select = send.clone();
        let active = i == 0;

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
                ThemePalette::SURFACE_CARD
            })
            .child(
                hstack()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        text(row.label.clone())
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ThemePalette::TEXT_PRIMARY),
                    )
                    .child(text(row.status.label()).text_size(px(14.)).text_color(
                        if row.status == MachineStatus::Online {
                            ThemePalette::STATUS_LIVE
                        } else {
                            ThemePalette::TEXT_SECONDARY
                        },
                    ))
                    .child(if active {
                        text("✓")
                            .text_color(ThemePalette::ACCENT_BLUE)
                            .text_size(px(17.))
                            .into_element()
                    } else {
                        crate::theme::icons::symbol_svg(
                            crate::theme::icons::CHEVRON_RIGHT,
                            15.,
                            ThemePalette::TEXT_SECONDARY,
                        )
                        .into_element()
                    }),
            );
        // The selected workstation already has a full, interactive list below.
        if !active {
            for (needs, line) in &row.progress {
                if !filter || *needs {
                    card = card.child(
                        text(line.clone())
                            .text_size(px(15.))
                            .text_color(if *needs {
                                ThemePalette::STATUS_AMBER
                            } else {
                                ThemePalette::TEXT_SECONDARY
                            })
                            .line_height(LineHeight::Multiple(1.32)),
                    );
                }
            }
            card = card
                .role(AccessibilityRole::Button)
                .hint("Switch to this machine")
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    select(UiAction::SelectMachine(peer.clone()));
                });
        }
        group = group.child(card);
    }
    list = list.child(group);
    list
}
