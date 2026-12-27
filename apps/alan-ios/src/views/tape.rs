//! Workstream conversation and message receipts.
use super::*;
use crate::ap_model::MessageStatus;

/// Level 2 Workstream Detail pure continuous editorial Tape:
/// - User messages: right-aligned soft well bubble (`SURFACE_ELEVATED`).
/// - Tool steps: single collapsible quiet mono line (`N steps ▾`, tap to expand/collapse).
/// - Assistant prose: crisp editorial text directly on the Paper/Slate canvas (NO box).
pub fn workstream_detail_tape_view(
    ws: &WorkstreamSummary,
    blocking_yield: Option<&YieldCard>,
    tape: &[TapeEntry],
    expanded_steps: &BTreeSet<String>,
    insets: SafeAreaInsets,
    on_toggle_steps: Arc<dyn Fn(String) + Send + Sync>,
) -> View {
    let connected = TransportState::Connected {
        transport_path: String::new(),
    };
    let default_status = mascot::detail_status(ws, blocking_yield.is_some(), &connected, 1);
    workstream_detail_tape_view_with_status(
        ws,
        blocking_yield,
        tape,
        expanded_steps,
        default_status,
        insets,
        on_toggle_steps,
    )
}

/// Level 2 Workstream Detail Tape with an explicit transport- and concurrency-aware
/// mascot status `(mood, label)` (enabling Gear 2 turbo gallop, connecting, and
/// offline error silhouettes).
#[allow(
    clippy::too_many_arguments,
    reason = "pure Detail Tape projection accepting workstream, yield, tape, expanded steps, live mascot status, insets, and toggle callback"
)]
pub fn workstream_detail_tape_view_with_status(
    ws: &WorkstreamSummary,
    blocking_yield: Option<&YieldCard>,
    tape: &[TapeEntry],
    expanded_steps: &BTreeSet<String>,
    active_status: Option<(MascotMood, &'static str)>,
    insets: SafeAreaInsets,
    on_toggle_steps: Arc<dyn Fn(String) + Send + Sync>,
) -> View {
    let mut stream = vstack()
        .w_full()
        .gap(px(18.0))
        .pt(px(detail_top_clearance(insets)))
        .pb(px(insets.bottom + DETAIL_BOTTOM_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT + 4.0))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT + 4.0));

    if tape.is_empty() {
        let placeholder = if let Some((_, label)) =
            active_status.filter(|(mood, _)| *mood != MascotMood::NeedsYou)
        {
            label.to_string()
        } else if let Some(card) = blocking_yield {
            card.detail.clone().unwrap_or_else(|| card.title.clone())
        } else if !ws.new_output_delta.trim().is_empty() {
            ws.new_output_delta.trim().to_string()
        } else if ws.no_model {
            "This workstation has no model selected. Set up a model there to get replies."
                .to_string()
        } else if ws.is_personal {
            "Connected over Iroh. Speak or type below whenever you want to start a task."
                .to_string()
        } else {
            "Listening for live updates from this workstream…".to_string()
        };
        let empty_mark = match active_status {
            Some((mood, _)) => mascot::silhouette_view(mood, 28.0),
            None => mascot::hero_view(88.0),
        };
        return stream.child(
            vstack()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .pt(px(44.0))
                .child(empty_mark)
                .child(
                    text(placeholder)
                        .max_w(px(300.0))
                        .text_center()
                        .text_size(px(15.5))
                        .line_height(LineHeight::Multiple(1.55))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                ),
        );
    }

    for entry in tape {
        match entry {
            TapeEntry::User { text: body, status } => {
                let mut message = vstack().w_full().gap(px(5.0)).child(
                    hstack().w_full().justify_end().child(
                        view()
                            .max_w(relative(0.84))
                            .px(px(14.0))
                            .py(px(10.0))
                            .rounded(px(18.0))
                            .border_curve(BorderCurve::Continuous)
                            .bg(ThemePalette::SURFACE_ELEVATED)
                            .child(
                                text(body.clone())
                                    .text_size(px(15.0))
                                    .line_height(LineHeight::Multiple(1.38))
                                    .text_color(ThemePalette::TEXT_PRIMARY),
                            ),
                    ),
                );
                let label = status.label();
                let color = match status {
                    MessageStatus::NoModel | MessageStatus::Failed => ThemePalette::STATUS_DANGER,
                    _ => ThemePalette::TEXT_SECONDARY,
                };
                message = message.child(
                    hstack().w_full().justify_end().child(
                        text(label)
                            .max_w(relative(0.84))
                            .text_size(px(13.0))
                            .line_height(LineHeight::Multiple(1.4))
                            .text_color(color),
                    ),
                );
                stream = stream.child(message);
            }
            TapeEntry::Steps { id, label, items } => {
                let is_open = expanded_steps.contains(id);
                let chevron = if is_open { "▴" } else { "▾" };
                let toggle_cb = Arc::clone(&on_toggle_steps);
                let step_id = id.clone();

                let mut block = vstack().w_full().gap(px(6.0)).child(
                    hstack()
                        .min_h(px(32.0))
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_press(move || {
                            haptic(Haptic::Selection);
                            toggle_cb(step_id.clone());
                        })
                        .child(
                            text(format!("{label} {chevron}"))
                                .text_size(px(12.0))
                                .font_family("Menlo")
                                .text_color(ThemePalette::TEXT_SECONDARY),
                        ),
                );

                if is_open {
                    let mut trace = vstack()
                        .w_full()
                        .pl(px(12.0))
                        .gap(px(4.0))
                        .border_l_1()
                        .border_color(ThemePalette::BORDER_HAIRLINE);
                    for item in items {
                        trace = trace.child(
                            text(item.clone())
                                .text_size(px(11.5))
                                .font_family("Menlo")
                                .line_height(LineHeight::Multiple(1.45))
                                .text_color(ThemePalette::TEXT_TERTIARY),
                        );
                    }
                    block = block.child(trace);
                }
                stream = stream.child(block);
            }
            TapeEntry::Assistant { text: body } => {
                stream = stream.child(
                    text(body.clone())
                        .text_size(px(15.5))
                        .line_height(LineHeight::Multiple(1.58))
                        .letter_spacing(px(-0.15))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                );
            }
        }
    }

    if let Some((mood, label)) = active_status {
        let label_color = if mood == MascotMood::Error {
            ThemePalette::STATUS_DANGER
        } else {
            ThemePalette::TEXT_SECONDARY
        };
        stream = stream.child(
            hstack()
                .gap(px(8.0))
                .pt(px(2.0))
                .child(mascot::silhouette_view(mood, 22.0))
                .child(text(label).text_size(px(13.0)).text_color(label_color)),
        );
    }

    stream
}
