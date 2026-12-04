//! Center: Focus header, HITE decisions, plan, transcript and composer.
//! Reversible work stays quiet; decisions and their evidence come first.

use nsh_base::theme;
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::{
    MONO, Tone, button, card, column, heading, label, mono, muted, row, rule, source,
};
use crate::model::{
    ActionReceipt, Activity, Message, PlanStep, RequestKind, Role, is_reject, option_label,
    plan_glyph,
};
use crate::state::{Attention, Link, Store, role_prefix};

pub fn render(store: Store) -> View {
    let has_focus = move || store.focused().is_some();
    let transcript_end = element_ref();
    // Follow new output like a terminal does.
    effect(move || {
        let _ = store
            .focused()
            .map(|i| (i.snap.messages.len(), i.live.len(), i.snap.actions.len()));
        transcript_end.scroll_to_end(false);
    });
    column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(12.0))
        .p_4()
        .child(when(move || !has_focus(), move || empty_state(store)))
        .child(when(has_focus, move || header(store)))
        .child(when(has_focus, move || decisions(store)))
        .child(when(has_focus, move || plan(store)))
        .child(
            scroll()
                .element_ref(&transcript_end)
                .flex_1()
                .min_h(px(0.0))
                .child(when(has_focus, move || transcript(store))),
        )
        .child(when(has_focus, move || composer(store)))
}

fn empty_state(store: Store) -> View {
    column()
        .flex_1()
        .gap(px(10.0))
        .child(heading("Nothing attached"))
        .child(label(
            "Alan.app is a companion to the terminal. Each `alan` you run in a terminal \
             owns its instance; here you can attach to one, answer what is waiting on you, \
             read evidence and hand back to the terminal.",
        ))
        .child(muted(
            "Reads and writes go only through owner files over aP: io/input, machine/ctl \
             and requests/<id>/response. No private database, no daemon. Closing this \
             window detaches; it never stops an instance.",
        ))
        .child(
            row().child(button("Scan for running alan", Tone::Primary, move || {
                store.scan()
            })),
        )
}

fn header(store: Store) -> View {
    let field = move |f: fn(&crate::state::Instance) -> String| {
        move || store.focused().map(|i| f(&i)).unwrap_or_default()
    };
    column()
        .gap(px(6.0))
        .child(
            row()
                .child(heading(field(|i| i.label())))
                .child(muted(field(|i| i.state_text())))
                .child(view().flex_1())
                .child(when(
                    move || {
                        store
                            .focused()
                            .is_some_and(|i| i.snap.activity == Activity::Running)
                    },
                    move || button("Stop · Esc", Tone::Danger, move || store.interrupt()),
                ))
                .child(button("Copy alan attach", Tone::Plain, move || {
                    store.copy_attach()
                }))
                .child(button("Detach", Tone::Plain, move || {
                    if let Some(key) = store.focus.get_untracked() {
                        store.detach(&key);
                    }
                })),
        )
        .child(source(field(|i| {
            format!(
                "{} · /proc/{} · boot {}",
                i.agent_path(),
                i.agent_path().trim_start_matches("/agent/"),
                i.candidate.short_id()
            )
        })))
        .child(when(
            move || matches!(store.focused().map(|i| i.link), Some(Link::Lost(_))),
            move || {
                card()
                    .child(label(move || match store.focused().map(|i| i.link) {
                        Some(Link::Lost(reason)) => format!("Disconnected · {reason}"),
                        _ => String::new(),
                    }))
                    .child(row().child(button("Reattach", Tone::Plain, move || {
                        if let Some(key) = store.focus.get_untracked() {
                            store.reattach(&key);
                        }
                    })))
            },
        ))
}

fn focused_attention(store: Store) -> Vec<Attention> {
    let key = store.focus.get();
    store
        .attention()
        .into_iter()
        .filter(|a| Some(&a.key) == key.as_ref())
        .collect()
}

fn decisions(store: Store) -> View {
    column().gap(px(8.0)).child(each(
        move || focused_attention(store),
        |a: &Attention| format!("{}/{}", a.key, a.request.id),
        move |a, _| decision_card(store, a.get()),
    ))
}

/// One HITE decision: what, why, scope, then the owner's own choices.
fn decision_card(store: Store, attention: Attention) -> View {
    let request = attention.request.clone();
    let mut body = card()
        .border_color(move || theme().ring)
        .child(muted(format!("Waiting for you · {}", request.raw_kind)))
        .child(heading(request.title.clone()));
    if let Some(detail) = &request.detail {
        body = body.child(label(detail.clone()));
    }
    if let Some(reason) = &request.reason {
        body = body.child(muted(format!("Why: {reason}")));
    }
    if let Some(capability) = &request.capability {
        body = body.child(muted(format!("Capability: {capability}")));
    }
    body = body.child(source(attention.source.clone()));
    if !request.answerable_here() {
        return body.child(muted(
            "This request is a multi-field form. Answer it in the terminal (Copy alan attach).",
        ));
    }
    match request.kind {
        RequestKind::Confirmation => {
            let mut choices = row().gap(px(6.0));
            for option in request.choices() {
                let tone = if is_reject(&option) {
                    Tone::Danger
                } else if Some(&option) == request.default_option.as_ref()
                    || (request.default_option.is_none() && option == "approve")
                {
                    Tone::Primary
                } else {
                    Tone::Plain
                };
                let attention = attention.clone();
                let wire = option.clone();
                choices = choices.child(button(option_label(&option), tone, move || {
                    store.respond(&attention, &wire)
                }));
            }
            body.child(choices)
        }
        RequestKind::Input => {
            if let Some(q) = &request.question
                && !q.prompt.is_empty()
                && Some(&q.prompt) != request.detail.as_ref()
            {
                body = body.child(label(q.prompt.clone()));
            }
            let answers = request.quick_answers();
            let mut quick = row().gap(px(6.0));
            for (wire, caption) in answers.iter().cloned() {
                let attention = attention.clone();
                quick = quick.child(button(caption, Tone::Plain, move || {
                    store.respond(&attention, &wire)
                }));
            }
            if !answers.is_empty() {
                body = body.child(quick);
            }
            let send_attention = attention.clone();
            body.child(
                row()
                    .child(
                        view().flex_1().child(
                            input()
                                .placeholder("Your answer")
                                .value(move || store.answer_draft.get())
                                .on_change(move |v: &str| store.answer_draft.set(v.to_string()))
                                .on_submit(move |v: &str| store.respond(&attention, v)),
                        ),
                    )
                    .child(button("Send answer", Tone::Primary, move || {
                        let answer = store.answer_draft.get_untracked();
                        store.respond(&send_attention, &answer)
                    })),
            )
        }
    }
}

fn plan(store: Store) -> View {
    let steps = move || store.focused().map(|i| i.snap.plan).unwrap_or_default();
    column()
        .gap(px(4.0))
        .child(when(
            move || !steps().is_empty(),
            || muted("Plan · machine/ui/plan"),
        ))
        .child(each(
            steps,
            |s: &PlanStep| s.content.clone(),
            |step, _| {
                mono(move || {
                    let s = step.get();
                    format!("{} {}", plan_glyph(&s.status), s.content)
                })
            },
        ))
}

fn transcript(store: Store) -> View {
    let messages = move || store.focused().map(|i| i.snap.messages).unwrap_or_default();
    let actions = move || {
        store
            .focused()
            .map(|i| {
                let n = i.snap.actions.len();
                i.snap.actions[n.saturating_sub(8)..].to_vec()
            })
            .unwrap_or_default()
    };
    column()
        .gap(px(12.0))
        .pr_2()
        .child(when(
            move || messages().is_empty(),
            || muted("No messages on this Tape yet."),
        ))
        .child(each(
            messages,
            |m: &Message| {
                let mut hash = 0u64;
                for b in m.text.bytes().take(64) {
                    hash = hash.wrapping_mul(31).wrapping_add(u64::from(b));
                }
                (m.role as u8, m.text.len(), hash)
            },
            |m, _| message_row(m.get()),
        ))
        .child(when(
            move || store.focused().is_some_and(|i| !i.live.is_empty()),
            move || {
                text(move || store.focused().map(|i| i.live).unwrap_or_default())
                    .text_size(px(14.0))
                    .selectable(true)
            },
        ))
        .child(when(
            move || !actions().is_empty(),
            move || {
                column()
                    .gap(px(2.0))
                    .child(rule())
                    .child(muted("Recent Actions · actions/*"))
                    .child(each(
                        actions,
                        |a: &ActionReceipt| a.id.clone(),
                        |a, _| {
                            mono(move || {
                                let a = a.get();
                                let glyph = if a.running() { "●" } else { "·" };
                                format!("{glyph} {} · {}  ({})", a.title, a.status, a.id)
                            })
                        },
                    ))
            },
        ))
}

fn message_row(message: Message) -> View {
    match message.role {
        Role::Assistant => view().child(text(message.text).text_size(px(14.0)).selectable(true)),
        role => view()
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .bg(move || theme().muted)
            .child(
                text(format!("{}{}", role_prefix(role), message.text))
                    .text_size(px(13.0))
                    .font_family(MONO)
                    .selectable(true),
            ),
    }
}

fn composer(store: Store) -> View {
    let running = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.activity == Activity::Running)
    };
    let live = move || store.focused().is_some_and(|i| i.link == Link::Live);
    column()
        .gap(px(6.0))
        .child(
            view()
                .p_2()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().input)
                .child(
                    input()
                        .multiline(true)
                        .submit_behavior(SubmitBehavior::Submit)
                        .placeholder("Ask the focused Agent · Return sends · Shift+Return newline")
                        .value(move || store.draft.get())
                        .on_change(move |v: &str| store.draft.set(v.to_string()))
                        .on_submit(move |_: &str| store.submit(false)),
                ),
        )
        .child(
            row()
                .child(view().flex_1().child(muted(move || {
                    let Some(i) = store.focused() else {
                        return String::new();
                    };
                    let mut parts = vec![format!("→ {}/io/input", i.agent_path())];
                    if i.snap.queue_pending > 0 {
                        parts.push(format!("{} queued", i.snap.queue_pending));
                    }
                    if running() {
                        parts.push("Return queues next · Steer sends now".into());
                    }
                    parts.join(" · ")
                })))
                .child(when(running, move || {
                    button("Steer", Tone::Plain, move || store.submit(true))
                }))
                .child(when(live, move || {
                    button("Send", Tone::Primary, move || store.submit(false))
                })),
        )
}
