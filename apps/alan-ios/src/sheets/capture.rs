//! The label and the picker resolve the same live paths as SubmitCapture.
use super::*;
use crate::ap_model::TitleSource;

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;

fn label(ws: &WorkstreamSummary) -> String {
    if ws.title_source == TitleSource::Root {
        ws.title.clone()
    } else {
        // Keep the discriminator visible even when a long name is truncated.
        format!("#{} · {}", ws.pid, ws.title)
    }
}

impl MobileUiState {
    pub(crate) fn capture_label(&self) -> SharedString {
        let Some(ws) = self.snapshot.workstreams.iter().find(|ws| {
            Some(&ws.agent_path) == self.selected_capture_agent.as_ref()
                && self.snapshot.capture_destination(&ws.agent_path).is_some()
        }) else {
            return "Destination unavailable".into();
        };
        if matches!(self.transport_state, TransportState::Connected { .. }) {
            label(ws).into()
        } else {
            format!("Offline · {}", label(ws)).into()
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Choice {
    path: String,
    title: String,
    status: String,
    selected: bool,
}

fn choices(state: &MobileUiState) -> Vec<Choice> {
    let mut rows = Vec::new();
    if !matches!(state.transport_state, TransportState::Connected { .. }) {
        return rows;
    }
    for ws in &state.snapshot.workstreams {
        if state.snapshot.capture_destination(&ws.agent_path).is_none() {
            continue;
        }
        let is_root = ws.title_source == TitleSource::Root;
        let kind = if is_root { "Root Agent" } else { "Workstream" };
        let status = if ws.pending_yield_count > 0 {
            "needs you"
        } else if ws.no_model {
            "no model"
        } else {
            ws.activity.label()
        };
        let row = Choice {
            path: ws.agent_path.clone(),
            title: label(ws),
            status: format!("{kind} · {status}"),
            selected: state.selected_capture_agent.as_ref() == Some(&ws.agent_path),
        };
        if is_root {
            rows.insert(0, row);
        } else {
            rows.push(row);
        }
    }
    rows
}

fn target_rows(
    state: Signal<MobileUiState>,
    dispatch: ActionCallback,
    close: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let options = computed(move || state.with(choices));
    let empty = when(
        move || options.with(Vec::is_empty),
        || text("No destinations available. Check the workstation connection."),
    );
    let rows = each(
        move || options.get(),
        Clone::clone,
        move |entry, _| {
            let choice = entry.get();
            let send = dispatch.clone();
            let dismiss = close.clone();
            let mut row = hstack()
                .w_full()
                .gap(px(8.0))
                .py(px(12.0))
                .min_h(px(HIG_MIN_TAP_TARGET_PT))
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    send(UiAction::SelectCaptureTarget(choice.path.clone()));
                    dismiss();
                })
                .child(
                    vstack()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(3.0))
                        .child(
                            text(choice.title)
                                .text_size(px(16.0))
                                .text_color(ThemePalette::TEXT_PRIMARY)
                                .truncate(),
                        )
                        .child(
                            text(choice.status)
                                .text_size(px(13.0))
                                .text_color(ThemePalette::TEXT_SECONDARY),
                        ),
                );
            if choice.selected {
                row = row.child(
                    text("Selected")
                        .text_size(px(13.0))
                        .text_color(ThemePalette::ACCENT_BLUE),
                );
            }
            row
        },
    );
    vstack().w_full().child(empty).child(rows)
}

pub(crate) fn target_sheet(
    state: Signal<MobileUiState>,
    insets: SafeAreaInsets,
    dispatch: ActionCallback,
    close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let cancel = close.clone();
    let body = vstack()
        .w_full()
        .pt(px(22.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .gap(px(14.0))
        .child(sheet_header("Send to", None, move || close()))
        .child(target_rows(state, dispatch, cancel.clone()));
    modal()
        .presentation(ModalPresentation::PageSheet)
        .detents(vec![SheetDetent::Medium, SheetDetent::Large])
        .grabber(true)
        .close_on_swipe(true)
        .close_on_backdrop_press(true)
        .on_cancel(move || cancel())
        .child(
            scroll()
                .w_full()
                .h_full()
                .bg(ThemePalette::BG_GROUPED)
                .child(body),
        )
}
