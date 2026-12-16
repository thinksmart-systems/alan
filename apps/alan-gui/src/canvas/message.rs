use super::*;

pub(crate) fn message_row(message: Message, owner: Option<Store>) -> View {
    let by = |label, filled| {
        row()
            .gap(px(8.))
            .child(
                view()
                    .w(px(10.))
                    .h(px(10.))
                    .border_2()
                    .border_color(ink::accent)
                    .bg(if filled { ink::accent() } else { ink::clear() }),
            )
            .child(body(label).font_weight(FontWeight::SEMIBOLD))
    };
    let mut turn = column().gap(px(7.));
    match message.role {
        Role::Assistant => turn.child(by("Alan", true)).child(
            text_view()
                .markdown(Some(SharedString::from(message.text)))
                .text_size(px(ts::READING))
                .line_height(px(23.56))
                .letter_spacing(px(-0.13))
                .selectable(true),
        ),
        Role::User => turn.child(by("You", false)).child(
            body(message.text)
                .text_size(px(ts::DISPLAY))
                .font_weight(FontWeight(575))
                .line_height(px(26.6))
                .letter_spacing(px(-0.42))
                .selectable(true),
        ),
        Role::Command => {
            let command = if message.command_id.is_some() {
                format!("!{}", message.text)
            } else {
                message.text.clone()
            };
            turn = turn.child(by("You", false)).child(
                mono(command)
                    .text_size(px(ts::CODE))
                    .line_height(px(22.4))
                    .selectable(true),
            );
            if let Some((_, code, output)) = message.output {
                turn = turn
                    .child(view().mt(px(13.)).child(by("Shell", false)))
                    .child(
                        column()
                            .gap(px(0.))
                            .p(px(16.))
                            .bg(ink::well)
                            .child(
                                mono(format!("$ {}", message.text))
                                    .text_size(px(ts::CODE))
                                    .line_height(px(22.4))
                                    .selectable(true),
                            )
                            .child(
                                mono(output.trim_end_matches('\n').to_owned())
                                    .text_size(px(ts::CODE))
                                    .line_height(px(22.4))
                                    .selectable(true),
                            ),
                    )
                    .child(
                        text(format!(
                            "{}   Exit {code}",
                            if code == 0 { "✓" } else { "×" }
                        ))
                        .text_size(px(ts::PATH))
                        .text_color(if code == 0 {
                            ink::run()
                        } else {
                            ink::danger()
                        }),
                    );
                if let Some(store) = owner {
                    turn = turn.child(
                        row().child(
                            view()
                                .cursor_pointer()
                                .py(px(6.))
                                .on_press(move || store.browse_active("/mnt"))
                                .child(
                                    text("Browse mounted files  ↗")
                                        .text_size(px(ts::CODE))
                                        .text_color(ink::accent),
                                ),
                        ),
                    );
                }
            }
            turn
        }
    }
}

pub(crate) fn usage_readout(i: &Instance) -> Option<String> {
    let u = i.snap.usage.as_ref()?;
    let mut parts = Vec::new();
    if u.context_window > 0 {
        let pct = (u.context_tokens as f64 / u.context_window as f64 * 100.0).round();
        parts.push(format!("ctx {pct:.0}%"));
    }
    if u.session_tokens > 0 {
        parts.push(format!("session {} tok", compact_tokens(u.session_tokens)));
    }
    if let Some(cost) = u.session_cost_usd {
        parts.push(format!("session {}", compact_cost(cost)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}
