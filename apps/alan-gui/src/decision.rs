//! The focused Agent and the cross-project Yield inspector use the same request options.
use crate::{
    agent_bridge::ids,
    components::*,
    model::{RequestKind, is_reject, option_label},
    state::{Attention, Store},
    tactile,
};
use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, use_part};

/// A decision: what is asked and the owner's choices up front; why, scope and
/// the namespace source behind "Details".
pub(crate) fn render(store: Store, attention: Attention) -> View {
    let request = attention.request.clone();
    let id = attention.identity();
    let details_id = id.clone();
    let toggle_id = id.clone();
    let mut head = column()
        .gap(px(4.0))
        .child(
            row().gap(px(6.0)).child(status_dot(8.0, ink::wait)).child(
                small("Needs you")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink::wait),
            ),
        )
        .child(title(request.title.clone()));
    if let Some(detail) = &request.detail {
        head = head.child(body(detail.clone()).text_color(ink::muted));
    }
    if let Some(q) = &request.question
        && !q.prompt.is_empty()
        && Some(&q.prompt) != request.detail.as_ref()
    {
        head = head.child(body(q.prompt.clone()).text_color(ink::muted));
    }

    let reason = request.reason.clone();
    let capability = request.capability.clone();
    let source = attention.source.clone();
    let raw_kind = request.raw_kind;
    let details = when(
        move || store.details_open.get().as_deref() == Some(details_id.as_str()),
        move || {
            let mut d = column().gap(px(4.0));
            if let Some(reason) = &reason {
                d = d.child(small(format!("Why: {reason}")));
            }
            if let Some(capability) = &capability {
                d = d.child(small(format!("Capability: {capability}")));
            }
            let inner = d
                .child(small(format!("Kind: {raw_kind}")))
                .child(path(source.clone()));
            let well = column()
                .p(px(12.0))
                .rounded(px(R_SM))
                .bg(ink::well)
                .child(tactile::stagger_content(inner, 60.0, 120.0));
            tactile::reveal(well, 0.0, -6.0, None, tactile::EXPAND_MS, true)
        },
    );

    let decision_card = card()
        .rounded(px(0.0))
        .child(
            view()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(3.))
                .h_full()
                .bg(ink::wait),
        )
        .p(px(16.0))
        .gap(px(12.0))
        .child(row().items_start().child(head.flex_1()).child(button(
            move || {
                if store.details_open.get().as_deref() == Some(id.as_str()) {
                    "Hide details"
                } else {
                    "Details"
                }
            },
            Tone::Quiet,
            move || {
                let id = toggle_id.clone();
                store.details_open.update(|open| {
                    *open = if open.as_deref() == Some(id.as_str()) {
                        None
                    } else {
                        Some(id)
                    }
                })
            },
        )))
        .child(details)
        .child(answers(store, &attention));
    tactile::reveal(decision_card, 0.0, 10.0, Some(0.98), tactile::CARD_MS, true)
}

pub(crate) fn answers(store: Store, attention: &Attention) -> View {
    let request = &attention.request;
    let mut choices = row().gap(px(12.0));
    if !request.answerable_here() {
        let target = attention.clone();
        let focused = move || {
            store
                .focused()
                .is_some_and(|i| i.key() == target.key && i.agent_path() == target.agent)
        };
        let target = attention.clone();
        let current = focused.clone();
        choices = choices
            .child(small(
                "This form has several fields. Answer it in the terminal.",
            ))
            .child(view().flex_1())
            .child(button(
                move || {
                    if current() {
                        "Copy attach command"
                    } else {
                        "Jump to Agent"
                    }
                },
                Tone::Plain,
                move || {
                    if focused() {
                        store.copy_attach()
                    } else {
                        store.jump_to_yield(&target)
                    }
                },
            ));
    } else if request.kind == RequestKind::Confirmation {
        choices = choices.justify_end().flex_wrap().gap(px(6.));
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
            choices = choices.child(button_sized(
                option_label(&option),
                tone,
                BtnSize::Xs,
                move || store.respond(&attention, &option),
            ));
        }
    } else {
        for (wire, label) in request.quick_answers() {
            let attention = attention.clone();
            choices = choices.child(button(label, Tone::Plain, move || {
                store.respond(&attention, &wire)
            }));
        }
        let submit = attention.clone();
        let send = attention.clone();
        let answer_parts = use_part::<InputParts>(ids::YIELD_ANSWER_DRAFT);
        let answer_input = {
            let inp = input()
                .placeholder("Or type an answer")
                .value(move || store.answer_draft.get())
                .on_submit(move |v: &str| {
                    if !v.trim().is_empty() {
                        store.respond(&submit, v)
                    }
                });
            if let Some(p) = answer_parts {
                p.bind_text_input(inp)
            } else {
                inp.on_change(move |v: &str| store.answer_draft.set(v.to_string()))
            }
        };
        choices = choices
            .child(
                view()
                    .flex_1()
                    .h(px(28.0))
                    .px(px(10.0))
                    .justify_center()
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line_strong)
                    .bg(ink::card)
                    .child(answer_input),
            )
            .child(button("Answer", Tone::Primary, move || {
                let answer = store.answer_draft.get_untracked();
                if !answer.trim().is_empty() {
                    store.respond(&send, &answer)
                }
            }));
    }

    choices
}
