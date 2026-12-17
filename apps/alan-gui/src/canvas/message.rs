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
    let line = readout(i.snap.usage.as_ref()?, false, false);
    (!line.is_empty()).then_some(line)
}

fn readout(u: &crate::model::Usage, metrics: bool, compact: bool) -> String {
    let mut parts = Vec::new();
    if u.context_window > 0 {
        let pct = u.context_tokens as f64 / u.context_window as f64 * 100.;
        parts.push(format!("ctx {pct:.0}%"));
    }
    if metrics {
        if let Some(hit) = u.cached_input_tokens.filter(|_| u.input_tokens > 0) {
            let pct = hit.min(u.input_tokens) as f64 / u.input_tokens as f64 * 100.;
            parts.push(format!("cache {pct:.0}%"));
        }
        if let Some(ms) = u.generation_ms.filter(|&ms| ms > 0 && u.output_tokens > 0) {
            parts.push(format!(
                "{:.1} tok/s",
                u.output_tokens as f64 * 1000. / ms as f64
            ));
        }
    }
    if !compact && u.session_tokens() > 0 {
        parts.push(format!(
            "session {} tok",
            compact_tokens(u.session_tokens())
        ));
    }
    if let Some(cost) = u.session_cost_usd {
        parts.push(compact_cost(cost));
    }
    parts.join(" · ")
}

pub(super) fn usage_footer(store: Store) -> View {
    let compact = signal(false);
    let line = move |short| {
        store
            .focused()
            .and_then(|i| i.snap.usage)
            .map(|u| readout(&u, true, short))
            .unwrap_or_default()
    };
    row()
        .flex_1()
        .min_w(px(0.))
        .justify_end()
        .on_layout(move |b: &Bounds<Points>| {
            let narrow = b.size.width.0 < 440.;
            if compact.get_untracked() != narrow {
                compact.set(narrow);
            }
        })
        .tooltip(crate::desktop::hint(move || {
            format!(
                "{}\nCache shows reused input this turn.\nSpeed includes model wait and excludes tools.",
                line(false)
            )
        }))
        .child(mono_small(move || line(compact.get())).truncate())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_usage;

    #[test]
    fn turn_rates_need_evidence_and_do_not_use_session_totals() {
        let usage = parse_usage(br#"{"version":1,"input_tokens":40,"cached_input_tokens":10,"output_tokens":9,"generation_ms":1500,"session_input_tokens":400,"session_output_tokens":90}"#).unwrap();
        assert_eq!(
            readout(&usage, true, false),
            "cache 25% · 6.0 tok/s · session 490 tok"
        );
        assert_eq!(readout(&usage, true, true), "cache 25% · 6.0 tok/s");
        assert_eq!(readout(&usage, false, false), "session 490 tok");
        let old = parse_usage(br#"{"version":1,"input_tokens":30,"output_tokens":20}"#).unwrap();
        assert_eq!(readout(&old, true, false), "");
        let zero = parse_usage(br#"{"version":1,"input_tokens":30,"cached_input_tokens":0,"output_tokens":20,"generation_ms":0}"#).unwrap();
        assert_eq!(readout(&zero, true, false), "cache 0%");
    }
}
