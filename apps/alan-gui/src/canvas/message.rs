use super::*;
use alan_agent_protocol::InputSource;

fn author(label: &'static str, color: fn() -> Hsla) -> Text {
    small(label)
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
}

pub(super) fn reply(content: impl Fn() -> String + 'static, streaming: bool) -> View {
    column().gap(px(2.)).px(px(13.)).child(
        text_view()
            .markdown(move || Some(SharedString::from(content())))
            .text_size(px(ts::READING))
            .line_height(px(21.))
            .options(MarkdownOptions {
                streaming,
                ..Default::default()
            })
            .selectable(true),
    )
}

fn prompt(text: String, command: bool) -> Text {
    body(text)
        .font_family(if command { MONO } else { "system-ui" })
        .text_size(px(ts::READING))
        .line_height(px(21.))
        .selectable(true)
}

pub(super) fn outgoing(text: String, pending: Option<&'static str>) -> View {
    request(text, pending, false)
}
fn request(text: String, pending: Option<&'static str>, external: bool) -> View {
    let command = text.starts_with('!');
    let mut block = column().items_end().pl(px(44.)).gap(px(2.)).child(
        column()
            .gap(px(2.))
            .min_w(px(0.))
            .px(px(13.))
            .py(px(6.))
            .bg(ink::accent_wash)
            .child(when(
                move || external,
                || {
                    row()
                        .gap(px(5.))
                        .child(icon16(include_str!("../../assets/iconmcp/bot.path"), false))
                        .child(author("External agent", ink::accent))
                },
            ))
            .child(prompt(text, command)),
    );
    if let Some(status) = pending {
        block = block.child(caption(status));
    }
    block
}

pub(crate) fn message_row(message: Message, owner: Option<Store>) -> View {
    if message.role == Role::Assistant {
        return reply(move || message.text.clone(), false);
    }
    let command = message.role == Role::Command;
    let text = if command && message.command_id.is_some() {
        format!("!{}", message.text)
    } else {
        message.text
    };
    let mut turn = match message.source {
        Some(source) => request(text, None, source == InputSource::ExternalAgent),
        None => column()
            .gap(px(2.))
            .px(px(13.))
            .child(author("Input", ink::muted))
            .child(prompt(text, command)),
    };
    if let Some((_, code, output)) = message.output {
        turn = column()
            .gap(px(8.))
            .child(turn)
            .child(row().gap(px(9.)).child(author("Shell", ink::muted)).child(
                small(format!("Exit {code}")).text_color(if code == 0 {
                    ink::run
                } else {
                    ink::danger
                }),
            ))
            .child(
                column().p(px(12.)).bg(ink::well).child(
                    mono(output.trim_end_matches('\n').to_owned())
                        .text_size(px(ts::CODE))
                        .line_height(px(21.))
                        .selectable(true),
                ),
            );
        if let Some(store) = owner {
            let mut actions = row().flex_wrap();
            if let Some((path, line)) = result_location(&output)
                && let Some(boot) = store.focus.get_untracked()
            {
                let label = format!("Open {}:{line} ↗", path.rsplit('/').next().unwrap_or(path));
                let path = path.to_owned();
                actions = actions.child(button_sized(label, Tone::Quiet, BtnSize::Sm, move || {
                    store.browse_location(&boot, &path, line)
                }));
            }
            turn = turn.child(actions.child(button_sized(
                "Browse mounted files ↗",
                Tone::Quiet,
                BtnSize::Sm,
                move || store.browse_active("/mnt"),
            )));
        }
    }
    turn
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

// An explicit namespace location is a navigation hint, never a Host path.
fn result_location(output: &str) -> Option<(&str, usize)> {
    let positive = |s: &str| {
        s.parse::<usize>()
            .ok()
            .filter(|&n| n > 0 && !s.starts_with('+'))
    };
    output.split_whitespace().find_map(|word| {
        let (path, rest) = word.split_once(':')?;
        if !path.starts_with("/mnt/") || path[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return None;
        }
        let mut parts = rest.strip_suffix(':').unwrap_or(rest).split(':');
        let n = positive(parts.next()?)?;
        if let Some(col) = parts.next() {
            positive(col)?;
        }
        (parts.next().is_none()).then_some((path, n))
    })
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
    #[test]
    fn finds_first_valid_mnt_location() {
        let out = "error: /home/x/a.rs:1:2\n--> /mnt/work/src/lib.rs:22:4\n/mnt/work/test.sh:9: failed\n/mnt/../bad:1 /mnt/a//b:2 /mnt/ok.rs:0 /mnt/ok.rs:3:0 /mnt/ok.rs:4:5:6 /mnt/ok.rs:7";
        assert_eq!(result_location(out), Some(("/mnt/work/src/lib.rs", 22)));
        assert_eq!(
            result_location("/mnt/work/test.sh:9: failed"),
            Some(("/mnt/work/test.sh", 9))
        );
        assert_eq!(
            result_location(
                "/mnt/../bad:1 /mnt/a//b:2 /mnt/ok.rs:0 /mnt/ok.rs:3:0 /mnt/ok.rs:4:5:6 /mnt/ok.rs:7"
            ),
            Some(("/mnt/ok.rs", 7))
        );
        assert_eq!(
            result_location("/home/mnt/a.rs:1 /mnt/./a:1 /mnt/a:1:abc"),
            None
        );
    }
}
