//! Only a deliberate second tap can replace a shared session. The catalog is
//! fetched on demand. Keep this separate from the live destination picker.
use super::*;
use crate::controller::history::{HistoryAction, HistoryPanel};
use crate::history::{HistoryCatalog, HistoryCoverage, HistoryEntry};

fn note(message: impl Into<SharedString>) -> impl IntoElement {
    text(message.into())
        .text_size(px(14.0))
        .line_height(LineHeight::Multiple(1.36))
        .text_color(ThemePalette::TEXT_SECONDARY)
}

fn action(label: &'static str, command: HistoryAction, send: &ActionCallback) -> View {
    let send = send.clone();
    pill_button(
        label,
        None,
        ThemePalette::ACTION_PRIMARY,
        ThemePalette::TEXT_ON_ACCENT,
        move || send(UiAction::History(command.clone())),
    )
}

fn title(entry: &HistoryEntry) -> String {
    if entry.goal_snippet.trim().is_empty() {
        "Untitled session".to_owned()
    } else {
        entry.goal_snippet.clone()
    }
}

fn sessions(catalog: &HistoryCatalog, send: &ActionCallback) -> View {
    let mut body = vstack().w_full().gap(px(16.0));
    let message = match catalog.coverage {
        HistoryCoverage::Disabled => "History is turned off on this workstation.",
        HistoryCoverage::Unavailable => "The workstation could not read its history.",
        HistoryCoverage::Partial | HistoryCoverage::Unknown => {
            "Some history is missing. These sessions are read-only."
        }
        HistoryCoverage::Complete if catalog.entries.is_empty() => {
            "No saved Alan sessions in this project."
        }
        HistoryCoverage::Complete => "Alan sessions in the current project on this workstation.",
    };
    body = body
        .child(action(
            "Current messages",
            HistoryAction::Recent(None),
            send,
        ))
        .child(note(message));
    for entry in &catalog.entries {
        let id = entry.rollout_id.clone();
        let able = catalog.can_resume(&id);
        let tag = if Some(&id) == catalog.current_rollout_id.as_ref() {
            "Current"
        } else if entry.live == Some(true) {
            "In use"
        } else if able {
            "Resume…"
        } else {
            "Read-only"
        };
        let mut row = vstack()
            .w_full()
            .min_h(px(HIG_MIN_TAP_TARGET_PT))
            .gap(px(4.0))
            .py(px(8.0))
            .child(
                text(title(entry))
                    .text_size(px(16.0))
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(note(format!(
                "{} · {} turns",
                entry.updated_at, entry.turn_count
            )))
            .child(text(tag).text_size(px(15.)).text_color(if able {
                ThemePalette::ACCENT_BLUE
            } else {
                ThemePalette::TEXT_SECONDARY
            }));
        if able {
            let send = send.clone();
            row = row.cursor_pointer().on_press(move || {
                send(UiAction::History(HistoryAction::Choose(id.clone())));
            });
        }
        body = body.child(row);
    }
    body.child(action("Refresh", HistoryAction::Open, send))
}

fn contents(panel: &HistoryPanel, send: &ActionCallback) -> View {
    let body = vstack().w_full().gap(px(16.0));
    match panel {
        HistoryPanel::Closed => body.child(action("Refresh history", HistoryAction::Open, send)),
        HistoryPanel::Loading => body.child(note("Reading history…")),
        HistoryPanel::Browse(catalog) => sessions(catalog, send),
        HistoryPanel::Messages(view) => {
            let mut list = body.child(text(view.title.clone()).text_size(px(18.0)).text_color(ThemePalette::TEXT_PRIMARY));
            if let Some((expected, proof)) = &view.evidence {
                list = list.child(note(proof.clone())).child(action("Refresh evidence",
                    HistoryAction::Evidence(view.path.clone(), expected.clone()), send));
            }
            let heading = if view.clipped {
                "Recent messages on this workstation. Some text is omitted."
            } else if view.lines.is_empty() {
                "No recent conversation messages on this workstation."
            } else {
                "Recent messages on this workstation"
            };
            list = list.child(note(heading));
            for (role, message) in &view.lines {
                list = list.child(vstack().w_full().gap(px(4.0)).child(note(*role))
                    .child(text(message.clone()).text_size(px(16.)).text_color(ThemePalette::TEXT_PRIMARY)));
            }
            list = list.child(action("Refresh messages", HistoryAction::Recent(Some(view.path.clone())), send));
            if view.root {
                list = list.child(action("All sessions", HistoryAction::Open, send));
            }
            list
        }
        HistoryPanel::Confirm(catalog, id) => {
            let Some(entry) = catalog.entries.iter().find(|e| &e.rollout_id == id) else {
                return body.child(note("Session unavailable. Refresh history."));
            };
            body.child(text(title(entry)).text_size(px(18.)).text_color(ThemePalette::TEXT_PRIMARY))
                .child(note(format!("{} · {} turns", entry.updated_at, entry.turn_count)))
                .child(note("This replaces Alan’s current session on this workstation for all connected devices. Saved messages won’t be sent again."))
                .child(action("Switch session", HistoryAction::Confirm(id.clone()), send))
                .child(action("Cancel", HistoryAction::Cancel, send))
        }
        HistoryPanel::Switching => body.child(note("Checking the workstation and switching sessions…")),
        HistoryPanel::Pending(..) => body
            .child(note("Switch unconfirmed. Check the workstation before sending anything. Checking again won’t repeat the switch."))
            .child(action("Check again", HistoryAction::Open, send)),
        HistoryPanel::RootChanged => body.child(note("Alan switched sessions. The workstation didn’t verify which session was restored. Check the current session before sending.")).child(action("Current messages", HistoryAction::Recent(None), send)),
        HistoryPanel::Restored => body.child(note("Session restored. Continue with Alan on this workstation.")).child(action("Current messages", HistoryAction::Recent(None), send)),
        HistoryPanel::Problem(message) => body.child(note(message.clone())).child(action("Current messages", HistoryAction::Recent(None), send)).child(action("Refresh history", HistoryAction::Open, send)),
    }
}

pub(crate) fn history_sheet(
    state: Signal<MobileUiState>,
    insets: SafeAreaInsets,
    dispatch: ActionCallback,
    close: Arc<dyn Fn() + Send + Sync>,
) -> Dialog {
    let dismiss = {
        let dispatch = dispatch.clone();
        Arc::new(move || {
            close();
            dispatch(UiAction::History(HistoryAction::Close));
        })
    };
    let cancel = dismiss.clone();
    let panel = computed(move || {
        state.with(|s| {
            if matches!(s.transport_state, TransportState::Connected { .. }) {
                s.history.clone()
            } else {
                HistoryPanel::Problem("Reconnect to see session history.".into())
            }
        })
    });
    let rev = std::sync::atomic::AtomicU64::new(0);
    let body = vstack()
        .w_full()
        .pt(px(22.0))
        .pb(px(insets.bottom + 24.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .gap(px(14.0))
        .child(sheet_header("Workstation history", None, move || dismiss()))
        .child(each(
            move || {
                vec![(
                    rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    panel.get(),
                )]
            },
            |(key, _)| *key,
            move |p, _| contents(&p.get().1, &dispatch),
        ));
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

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
