use super::*;
use alan_agent_protocol::{InputClient, InputOrigin};

fn author(label: &'static str, color: fn() -> Hsla) -> Text {
    small(label)
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
}

pub(super) fn reply(content: impl Fn() -> String + 'static, streaming: bool) -> View {
    column().gap(px(2.)).px(px(13.)).child(
        text_view()
            .markdown(move || {
                let raw = content();
                let rendered = if streaming {
                    sanitize_streaming_markdown(&raw)
                } else {
                    raw
                };
                Some(SharedString::from(rendered))
            })
            .text_size(px(ts::READING))
            .line_height(px(21.))
            .options(MarkdownOptions {
                streaming,
                ..Default::default()
            })
            .selectable(true),
    )
}

/// Strips incomplete trailing markdown markers so streaming output does not
/// flash raw syntax tokens (`**`, `` ` ``, `~~`, unclosed code fences) mid-token.
pub(crate) fn sanitize_streaming_markdown(raw: &str) -> String {
    let mut out = raw.to_string();
    let fence_count = out
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    if fence_count % 2 == 1 {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```");
        return out;
    }

    // Trim dangling trailing inline delimiter prefixes at the very end of the stream.
    let trimmed_end = out.trim_end_matches([' ', '\t']);
    for marker in ["***", "**", "~~", "__", "`", "*", "_"] {
        if let Some(prefix) = trimmed_end.strip_suffix(marker) {
            let prev = prefix.chars().last();
            if prev.is_none() || prev.is_some_and(char::is_whitespace) {
                return prefix.to_string();
            }
        }
    }
    out
}

/// Single minimal live status row at the bottom of the active turn (Kubai 031),
/// paired with the same-source S2 pixel rabbit monochrome silhouette micro-animation.
pub(super) fn turn_status_line(store: Store) -> View {
    use crate::activity::AgentPhase;
    use crate::mascot::{MascotMood, mood_for_phase, status_silhouette};

    let celebrated: Signal<Option<(String, String)>> = signal(None);
    let was_active: Stored<Option<(String, String)>> = stored(None);

    let live_status = computed(move || {
        let has_live = store.focused_has_live();
        store
            .with_focused(|i| {
                let phase = i.agent_phase(has_live)?;
                let mood = mood_for_phase(phase, i, has_live);
                let identity = (i.key().to_string(), i.agent_path());
                if !phase.is_active() && phase != AgentPhase::Error {
                    return Some((identity, phase, mood, None, None));
                }
                let snap = &i.snap;
                let running_actions: Vec<&ActionReceipt> = snap
                    .actions
                    .iter()
                    .filter(|a| a.running_in_current_turn())
                    .collect();
                let running_children = crate::desktop::agents_monitor::running_children(i);
                let detail = match phase {
                    AgentPhase::Working => {
                        if running_actions.len() > 1 {
                            Some(format!("Running {} tools", running_actions.len()))
                        } else {
                            running_actions.first().map(|a| preview(&a.title, 48))
                        }
                    }
                    AgentPhase::Thinking => {
                        if i.link == Link::Attaching {
                            Some("Connecting…".into())
                        } else if running_children > 0 {
                            Some(if running_children == 1 {
                                "1 subagent active".into()
                            } else {
                                format!("{running_children} subagents active")
                            })
                        } else if has_live {
                            Some("Responding…".into())
                        } else {
                            snap.actions
                                .iter()
                                .rev()
                                .find(|a| a.in_current_turn)
                                .map(|a| format!("Last · {} · {}", preview(&a.title, 40), a.status))
                        }
                    }
                    AgentPhase::Waiting => {
                        if !snap.requests.is_empty() {
                            Some("Waiting for your decision".into())
                        } else if snap.queue.paused {
                            Some("Queue paused".into())
                        } else {
                            Some("Paused".into())
                        }
                    }
                    AgentPhase::Error => snap
                        .notice
                        .as_ref()
                        .filter(|n| n.is_error)
                        .map(|n| preview(&n.message, 56))
                        .or_else(|| {
                            snap.actions
                                .iter()
                                .rev()
                                .find(|a| a.in_current_turn && a.failed())
                                .map(|a| format!("{} failed", preview(&a.title, 44)))
                        })
                        .or_else(|| match &i.link {
                            Link::Lost(_) => Some("Disconnected".into()),
                            _ => None,
                        }),
                    AgentPhase::Done => None,
                };
                Some((identity, phase, mood, detail, snap.telemetry.elapsed_ms))
            })
            .flatten()
    });

    // Track only `(identity, phase)` transitions so elapsed-ms ticks never cancel the
    // 1.4s `DoneJump` timer, and Done-to-Done focus switches always clear prior celebration.
    let phase_key = computed(move || {
        live_status.with(|s| s.as_ref().map(|(id, phase, _, _, _)| (id.clone(), *phase)))
    });

    effect(move || {
        let current = phase_key.get();
        untracked(|| match current {
            Some((id, phase)) if phase.is_active() => {
                was_active.replace(Some(id));
                if celebrated.get_untracked().is_some() {
                    celebrated.set(None);
                }
            }
            Some((id, AgentPhase::Done)) => {
                if was_active.replace(None).as_ref() == Some(&id) {
                    let id_check = id.clone();
                    celebrated.set(Some(id));
                    drop(set_timeout(
                        std::time::Duration::from_millis(1400),
                        move || {
                            if celebrated.get_untracked().as_ref() == Some(&id_check) {
                                celebrated.set(None);
                            }
                        },
                    ));
                } else if celebrated.get_untracked().is_some() {
                    celebrated.set(None);
                }
            }
            _ => {
                was_active.replace(None);
                if celebrated.get_untracked().is_some() {
                    celebrated.set(None);
                }
            }
        });
    });

    let visible = computed(move || {
        let entry = live_status.get()?;
        let (id, phase, mood, detail, elapsed) = entry;
        if phase.is_active() || phase == AgentPhase::Error {
            Some((phase, mood, detail, elapsed))
        } else if phase == AgentPhase::Done && celebrated.get().as_ref() == Some(&id) {
            Some((phase, MascotMood::Done, None, elapsed))
        } else {
            None
        }
    });

    view().child(when(
        move || visible.with(Option::is_some),
        move || {
            let mood = move || {
                visible
                    .with(|s| s.as_ref().map(|(_, mood, _, _)| *mood))
                    .unwrap_or(MascotMood::Thinking)
            };
            let is_error = move || mood() == MascotMood::Error;
            let text_label = move || {
                visible
                    .with(|s| {
                        s.as_ref().map(|(phase, _, detail, _)| match detail {
                            Some(detail) if !detail.is_empty() => {
                                format!("{} · {detail}", phase.label())
                            }
                            _ => phase.label().to_string(),
                        })
                    })
                    .unwrap_or_default()
            };
            let elapsed = move || {
                visible
                    .with(|s| s.as_ref().and_then(|(_, _, _, ms)| *ms).map(compact_ms))
                    .unwrap_or_default()
            };
            row()
                .px(px(13.))
                .py(px(3.))
                .gap(px(8.))
                .items_center()
                .child(status_silhouette(mood, 24.))
                .child(
                    small(text_label)
                        .min_w(px(0.))
                        .truncate()
                        .text_color(move || {
                            if is_error() {
                                ink::danger()
                            } else {
                                ink::muted()
                            }
                        }),
                )
                .child(when(
                    move || !elapsed().is_empty(),
                    move || mono_small(elapsed).text_color(ink::faint),
                ))
        },
    ))
}

fn prompt(text: String, command: bool) -> Text {
    body(text)
        .font_family(if command { MONO } else { "system-ui" })
        .text_size(px(ts::READING))
        .line_height(px(21.))
        .selectable(true)
}

pub(super) fn pending_input(text: String, status: &'static str) -> View {
    let command = text.starts_with('!');
    request(text, command, Some(InputOrigin::Desktop)).child(caption(status))
}

// Role determines alignment. Only the committed source may identify the sender.
fn request(text: String, command: bool, source: Option<InputOrigin>) -> View {
    let mut block = column().items_end().pl(px(44.)).gap(px(2.));
    let external = match source {
        Some(InputOrigin::Desktop) => None,
        Some(InputOrigin::ExternalAgent { input_client }) => Some(match input_client {
            Some(InputClient::Codex) => (
                "Codex",
                Some(include_str!("../../assets/clients/codex.path")),
            ),
            Some(InputClient::Antigravity) => (
                "Antigravity",
                Some(include_str!("../../assets/clients/antigravity.path")),
            ),
            Some(InputClient::ClaudeCode) => (
                "Claude Code",
                Some(include_str!("../../assets/clients/claudecode.path")),
            ),
            Some(InputClient::Unknown) | None => ("External agent", None),
        }),
        None => Some(("Input", None)),
    };
    if let Some((label, mark)) = external {
        let mut byline = row().gap(px(4.)).pr(px(6.));
        if let Some(path) = mark {
            byline = byline.child(brand_mark(path, 12., ink::muted));
        }
        block = block.child(byline.child(caption(label).text_color(ink::muted)));
    }
    block.child(
        column()
            .min_w(px(0.))
            .px(px(13.))
            .py(px(6.))
            .rounded(px(13.))
            .bg(ink::well)
            .child(prompt(text, command)),
    )
}

pub(crate) fn message_row(message: Message, owner: Option<Store>) -> View {
    if message.role == Role::Assistant {
        let review = owner.and_then(|s| crate::desktop::island::review_action(s, &message));
        let content = reply(move || message.text.clone(), false);
        return if let Some(action) = review {
            column().gap(px(4.)).child(content).child(action)
        } else {
            content
        };
    }
    let command = message.role == Role::Command;
    let text = if command && message.submission_id.is_some() {
        format!("!{}", message.text)
    } else {
        message.text
    };
    let reuse = owner
        .filter(|_| message.role == Role::User)
        .and_then(|store| crate::desktop::point::history::reuse(store, &text));
    let mut turn = request(text, command, message.source);
    if let Some(action) = reuse {
        turn = column()
            .gap(px(3.))
            .child(turn)
            .child(row().justify_end().child(action));
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextSeverity {
    Quiet,
    Normal,
    Warn,
    Danger,
}

fn context_fill_ratio(u: &crate::model::Usage) -> Option<f32> {
    (u.context_window > 0)
        .then(|| (u.context_tokens as f64 / u.context_window as f64).clamp(0.0, 1.0) as f32)
}

fn context_severity(ratio: f32) -> ContextSeverity {
    if ratio >= 0.90 {
        ContextSeverity::Danger
    } else if ratio >= 0.75 {
        ContextSeverity::Warn
    } else if ratio >= 0.20 {
        ContextSeverity::Normal
    } else {
        ContextSeverity::Quiet
    }
}

fn context_ring_color(severity: ContextSeverity) -> Hsla {
    match severity {
        ContextSeverity::Quiet => ink::faint(),
        ContextSeverity::Normal => ink::accent(),
        ContextSeverity::Warn => ink::wait(),
        ContextSeverity::Danger => ink::danger(),
    }
}

fn context_ring_arc_svg(ratio: f32) -> Option<String> {
    const FULL_RING: &str = "M6.5 1.7 A4.8 4.8 0 1 0 6.5 11.3 A4.8 4.8 0 1 0 6.5 1.7";
    if ratio <= 0.001 {
        return None;
    }
    if ratio >= 0.999 {
        return Some(FULL_RING.to_owned());
    }
    let clamped = ratio.clamp(0.04, 1.0);
    let theta = clamped * std::f32::consts::TAU;
    let end_x = 6.5 + 4.8 * theta.sin();
    let end_y = 6.5 - 4.8 * theta.cos();
    let large_arc = u8::from(clamped > 0.5);
    Some(format!(
        "M6.5 1.7 A4.8 4.8 0 {large_arc} 1 {end_x:.3} {end_y:.3}"
    ))
}

fn secondary_metrics(u: &crate::model::Usage, compact: bool) -> String {
    let mut parts = Vec::new();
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

fn usage_tooltip(u: &crate::model::Usage) -> String {
    let mut lines = Vec::new();
    if let Some(ratio) = context_fill_ratio(u) {
        lines.push(format!(
            "Context: {} / {} tokens ({:.0}%)",
            compact_tokens(u.context_tokens),
            compact_tokens(u.context_window),
            ratio * 100.0
        ));
    }
    if let Some(cached) = u.session_cached_input_tokens {
        let hit = cached.min(u.session_input_tokens);
        lines.push(format!(
            "Session input {} · cached {} · uncached {} · output {}",
            compact_tokens(u.session_input_tokens),
            compact_tokens(hit),
            compact_tokens(u.session_input_tokens - hit),
            compact_tokens(u.session_output_tokens)
        ));
    }
    let details = secondary_metrics(u, false);
    if !details.is_empty() {
        lines.push(details);
    }
    lines.push("Click to inspect Usage".into());
    lines.join("\n")
}

fn context_ring(usage: Memo<Option<crate::model::Usage>>) -> View {
    const TRACK_SVG: &str = "M6.5 1.7 A4.8 4.8 0 1 0 6.5 11.3 A4.8 4.8 0 1 0 6.5 1.7";
    view().flex_shrink_0().child(
        canvas(move || {
            let ratio = usage
                .with(|u| u.as_ref().and_then(context_fill_ratio))
                .unwrap_or(0.0);
            let mut painter = Painter::new()
                .stroke_color(ink::line_strong())
                .line_width(1.6)
                .stroke_svg(TRACK_SVG);
            if let Some(arc) = context_ring_arc_svg(ratio) {
                painter = painter
                    .stroke_color(context_ring_color(context_severity(ratio)))
                    .line_cap(nsh_core::canvas::LineCap::Round)
                    .line_width(1.6)
                    .stroke_svg(&arc);
            }
            painter
        })
        .w(px(13.))
        .h(px(13.)),
    )
}

pub(super) fn usage_footer(store: Store) -> View {
    let compact = signal(false);
    let usage = computed(move || store.focused().and_then(|i| i.snap.usage));
    let has_usage = move || {
        usage.with(|u| {
            u.as_ref()
                .is_some_and(|u| u.context_window > 0 || !secondary_metrics(u, false).is_empty())
        })
    };
    let has_context = move || usage.with(|u| u.as_ref().is_some_and(|u| u.context_window > 0));

    row()
        .flex_1()
        .min_w(px(0.))
        .justify_end()
        .on_layout(move |b: &Bounds<Points>| {
            let narrow = b.size.width.0 < 210.;
            if compact.get_untracked() != narrow {
                compact.set(narrow);
            }
        })
        .child(when(has_usage, move || {
            row()
                .cursor_pointer()
                .rounded(px(R_SM))
                .px(px(6.))
                .h(px(22.))
                .gap(px(5.))
                .items_center()
                .min_w(px(0.))
                .hover(|s| s.bg(ink::hover()))
                .tooltip(crate::desktop::hint(move || {
                    usage.with(|u| u.as_ref().map(usage_tooltip).unwrap_or_default())
                }))
                .on_press(move || store.open_stage_tab(StageTab::Usage))
                .child(when(has_context, move || {
                    row()
                        .gap(px(5.))
                        .items_center()
                        .flex_shrink_0()
                        .child(context_ring(usage))
                        .child(when(
                            move || !compact.get(),
                            move || {
                                mono_small(move || {
                                    usage
                                        .with(|u| u.as_ref().and_then(context_fill_ratio))
                                        .map(|r| format!("{:.0}%", r * 100.0))
                                        .unwrap_or_default()
                                })
                                .text_color(move || {
                                    let sev = usage
                                        .with(|u| u.as_ref().and_then(context_fill_ratio))
                                        .map(context_severity)
                                        .unwrap_or(ContextSeverity::Quiet);
                                    match sev {
                                        ContextSeverity::Warn => ink::wait(),
                                        ContextSeverity::Danger => ink::danger(),
                                        ContextSeverity::Quiet | ContextSeverity::Normal => {
                                            ink::muted()
                                        }
                                    }
                                })
                            },
                        ))
                }))
                .child(when(
                    move || {
                        let show_extra = !has_context() || !compact.get();
                        show_extra
                            && usage.with(|u| {
                                u.as_ref().is_some_and(|u| {
                                    !secondary_metrics(u, compact.get()).is_empty()
                                })
                            })
                    },
                    move || {
                        mono_small(move || {
                            let extra = usage
                                .with(|u| u.as_ref().map(|u| secondary_metrics(u, compact.get())))
                                .unwrap_or_default();
                            if has_context() && !extra.is_empty() {
                                format!("· {extra}")
                            } else {
                                extra
                            }
                        })
                        .truncate()
                    },
                ))
        }))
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
    fn chat_aligns_by_role_even_when_the_input_origin_is_missing_or_unknown() {
        let messages = crate::model::parse_tape(
            br#"{"kind":"message","role":"user","input_source":"desktop","content":"same"}
{"kind":"message","role":"user","input_source":"external_agent","content":"same"}
{"kind":"message","role":"user","content":"same"}
{"kind":"message","role":"user","input_source":"future","input_intent":"command","content":"same"}
{"kind":"message","role":"assistant","content":"same"}"#,
            5,
        );
        let (mut harness, markers) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
            let mut chat = column().w(px(360.));
            let mut markers = Vec::new();
            for message in messages {
                // A fixed-width child follows the same alignment as the bubble or reply.
                let marker = element_ref();
                chat = chat.child(
                    message_row(message, None)
                        .child(view().w(px(1.)).h(px(1.)).element_ref(&marker)),
                );
                markers.push(marker);
            }
            (column().child(chat), markers)
        });
        let nodes = harness.with_agent(move |_| {
            markers
                .into_iter()
                .map(|m| m.node().unwrap())
                .collect::<Vec<_>>()
        });
        let x = |i: usize| harness.core().measure(nodes[i]).unwrap().frame.origin.x.0;
        for i in 0..4 {
            assert_eq!(x(i), 359., "input {i} should hug the trailing edge");
        }
        assert!(x(4) < 30., "Alan replies should stay on the left");
    }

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

    #[test]
    fn sanitize_streaming_markdown_hides_dangling_markers_and_closes_open_fences() {
        assert_eq!(sanitize_streaming_markdown("Checking **"), "Checking ");
        assert_eq!(sanitize_streaming_markdown("Use `"), "Use ");
        assert_eq!(sanitize_streaming_markdown("Strike ~~"), "Strike ");
        assert_eq!(
            sanitize_streaming_markdown("Complete **bold** text."),
            "Complete **bold** text."
        );
        assert_eq!(
            sanitize_streaming_markdown("```rust\nlet x = 1;"),
            "```rust\nlet x = 1;\n```"
        );
        assert_eq!(
            sanitize_streaming_markdown("```rust\nlet x = 1;\n```"),
            "```rust\nlet x = 1;\n```"
        );
    }

    #[test]
    fn context_ring_clamps_ratio_classifies_severity_and_avoids_duplicate_ctx_label() {
        let low = parse_usage(
            br#"{"version":1,"context_tokens":10000,"context_window":100000,"input_tokens":40,"cached_input_tokens":20,"output_tokens":10,"generation_ms":1000}"#,
        )
        .unwrap();
        let low_ratio = context_fill_ratio(&low).unwrap();
        assert!((low_ratio - 0.10).abs() < 1e-4);
        assert_eq!(context_severity(low_ratio), ContextSeverity::Quiet);
        assert!(context_ring_arc_svg(low_ratio).is_some());
        let extra = secondary_metrics(&low, false);
        assert!(!extra.contains("ctx"));
        assert_eq!(extra, "cache 50% · 10.0 tok/s");
        assert!(usage_tooltip(&low).contains("Click to inspect Usage"));

        assert_eq!(context_severity(0.20), ContextSeverity::Normal);
        assert_eq!(context_severity(0.74), ContextSeverity::Normal);
        assert_eq!(context_severity(0.75), ContextSeverity::Warn);
        assert_eq!(context_severity(0.89), ContextSeverity::Warn);
        assert_eq!(context_severity(0.90), ContextSeverity::Danger);

        let over = parse_usage(br#"{"version":1,"context_tokens":150000,"context_window":100000}"#)
            .unwrap();
        assert_eq!(context_fill_ratio(&over), Some(1.0));
        assert_eq!(context_severity(1.0), ContextSeverity::Danger);
        assert!(context_ring_arc_svg(0.0).is_none());
    }
}
