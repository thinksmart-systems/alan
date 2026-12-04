//! Main pane: one focused session. Reading column in the middle, decisions
//! inline right above the composer, evidence one click away.

use nsh_base::{MarkdownOptions, text_view};
use nsh_core::element::{ImageSrc, input};
use nsh_core::prelude::*;

use crate::components::{
    BtnSize, DISPLAY, Tone, body, button, button_sized, caption, card, column, divider_h,
    divider_v_short, floating, hexa, ink, mono, path, raised, row, segment, segmented_bar, small,
    status, sunken,
};
use crate::model::{
    ActionReceipt, Activity, Message, PlanStep, RequestKind, Role, content_hash, is_reject,
    option_label, plan_glyph,
};
use crate::state::{Attention, Link, StageTab, Store};
use crate::{graph_view, tactile, tape_view};

const READING: f32 = 760.0;

pub fn render(store: Store) -> View {
    let has_focus = move || store.focused().is_some();
    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(when(move || !has_focus(), move || empty_state(store)))
        .child(when(has_focus, move || header(store)))
        .child(when(
            move || has_focus() && store.stage_tab.get() == StageTab::Conversation,
            move || conversation(store),
        ))
        .child(when(
            move || has_focus() && store.stage_tab.get() == StageTab::Tape,
            move || tape_view::render(store),
        ))
        .child(when(
            move || has_focus() && store.stage_tab.get() == StageTab::Graph,
            move || graph_view::render(store),
        ))
        .child(when(
            move || has_focus() && store.stage_tab.get() == StageTab::Conversation,
            move || dock(store),
        ))
}

/// Centered reading column helper.
pub fn reading(child: impl IntoElement) -> View {
    view()
        .flex()
        .flex_row()
        .justify_center()
        .px(px(28.0))
        .child(
            view()
                .flex_1()
                .max_w(px(READING))
                .min_w(px(0.0))
                .child(child),
        )
}

fn empty_state(store: Store) -> View {
    view()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(18.0))
        .p(px(40.0))
        .child(
            view()
                .p(px(7.0))
                .rounded(px(14.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::card())
                .shadow(raised())
                .child(
                    view()
                        .p(px(2.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(ink::line())
                        .bg(ink::well())
                        .shadow(sunken())
                        .child(
                            image(ImageSrc::rgba(
                                280,
                                354,
                                include_bytes!("rabbit.rgba").as_slice(),
                            ))
                            .w(px(140.0))
                            .h(px(177.0))
                            .rounded(px(6.0))
                            .overflow_hidden()
                            .object_fit(ResizeMode::Cover),
                        ),
                ),
        )
        .child(
            text("EVERYTHING IS A FILE. EVEN AN AGENT.")
                .font_family(DISPLAY)
                .text_size(px(30.0))
                .text_color(ink::klein()),
        )
        .child(
            body("Open a project folder right here, or attach to an alan running in a terminal. Everything stays inspectable over aP.")
                .text_color(ink::muted())
                .max_w(px(460.0)),
        )
        .child(
            row()
                .gap(px(10.0))
                .child(button_sized("Open project folder…", Tone::Primary, BtnSize::Md, move || {
                    store.pick_project()
                }))
                .child(button_sized("Scan terminals", Tone::Plain, BtnSize::Md, move || {
                    store.scan()
                }))
                .child(button("How it works", Tone::Quiet, move || {
                    store.xray_open.update(|open| *open = !*open)
                })),
        )
        .child(caption(
            "App-hosted projects checkpoint on Quit · Read-only over aP by default · writes only to io/input, machine/ctl and request answers",
        ))
}

fn header(store: Store) -> View {
    let dive_in = when(
        move || {
            store.focused().is_some_and(|i| {
                !i.snap.root_agent.is_empty() && i.agent_path() != i.snap.root_agent
            })
        },
        move || {
            row()
                .gap(px(6.0))
                .child(button_sized("Root", Tone::Quiet, BtnSize::Xs, move || {
                    if let Some(i) = store.focused() {
                        let k = i.key().to_string();
                        store.focus_agent(&k, i.snap.root_agent);
                    }
                }))
                .child(caption("▸"))
        },
    );

    let stage_switcher = segmented_bar()
        .child(segment(
            "Conversation",
            move || store.stage_tab.get() == StageTab::Conversation,
            move || store.stage_tab.set(StageTab::Conversation),
        ))
        .child(segment(
            "Tape",
            move || store.stage_tab.get() == StageTab::Tape,
            move || store.stage_tab.set(StageTab::Tape),
        ))
        .child(segment(
            "Graph",
            move || store.stage_tab.get() == StageTab::Graph,
            move || store.stage_tab.set(StageTab::Graph),
        ));

    let bar = row()
        .h(px(54.0))
        .px(px(20.0))
        .gap(px(10.0))
        .child(
            column()
                .gap(px(1.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            body(move || store.focused().map(|i| i.label()).unwrap_or_default())
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(dive_in)
                        .child(status(move || {
                            store.focused().map(|i| i.state_text()).unwrap_or_default()
                        })),
                )
                .child(path(move || {
                    store.focused().map(|i| i.agent_path()).unwrap_or_default()
                })),
        )
        .child(view().flex_1())
        .child(stage_switcher)
        .child(divider_v_short(18.0))
        .child(when(
            move || {
                store
                    .focused()
                    .is_some_and(|i| i.snap.activity == Activity::Running)
            },
            move || button("Stop  ⌘.", Tone::Danger, move || store.interrupt()),
        ))
        .child(when(
            move || {
                store
                    .focused()
                    .is_some_and(|i| i.snap.queue_paused && i.snap.activity != Activity::Running)
            },
            move || button("Continue", Tone::Primary, move || store.continue_queue()),
        ))
        .child(button("Terminal", Tone::Plain, move || store.copy_attach()))
        .child(button(
            move || {
                if store.xray_open.get() {
                    "Hide ns"
                } else {
                    "Namespace"
                }
            },
            Tone::Plain,
            move || store.xray_open.update(|open| *open = !*open),
        ))
        .child(button(
            move || {
                if store.focused().is_some_and(|i| i.managed) {
                    "Stop project"
                } else {
                    "Detach"
                }
            },
            Tone::Quiet,
            move || {
                if let Some(key) = store.focus.get_untracked() {
                    store.detach(&key);
                }
            },
        ));

    column().gap(px(0.0)).child(bar).child(divider_h())
}

fn conversation(store: Store) -> View {
    let end = element_ref();
    let at_bottom = signal(true);
    let last_seen = std::rc::Rc::new(std::cell::RefCell::new(
        None::<(String, usize, usize, usize)>,
    ));
    effect(move || {
        let cur = store.focused().map(|i| {
            (
                i.key().to_string(),
                i.snap.messages.len(),
                i.live.len(),
                i.snap.actions.len(),
            )
        });
        let Some(cur) = cur else {
            *last_seen.borrow_mut() = None;
            return;
        };
        let mut prev = last_seen.borrow_mut();
        let focus_changed = prev.as_ref().is_none_or(|p| p.0 != cur.0);
        let content_grew = prev
            .as_ref()
            .is_some_and(|p| p.1 != cur.1 || p.2 != cur.2 || p.3 != cur.3);
        *prev = Some(cur);
        drop(prev);
        if focus_changed {
            at_bottom.set(true);
            end.scroll_to_end(false);
        } else if content_grew && at_bottom.get_untracked() {
            end.scroll_to_end(false);
        }
    });
    view().flex().flex_col().flex_1().min_h(px(0.0)).child(
        scroll()
            .element_ref(&end)
            .flex_1()
            .min_h(px(0.0))
            .on_scroll(move |ev: &nsh_core::element::ScrollEvent| {
                let near_bottom =
                    ev.offset.y.0 + ev.size.height.0 + 48.0 >= ev.content_size.height.0;
                at_bottom.set(near_bottom);
            })
            .child(reading(
                column()
                    .gap(px(18.0))
                    .py(px(28.0))
                    .child(lost_banner(store))
                    .child(notice_banner(store))
                    .child(plan(store))
                    .child(process_receipts(store))
                    .child(transcript(store)),
            )),
    )
}

/// Inline clickable Process Receipt cards when child Agent Processes exist.
fn process_receipts(store: Store) -> View {
    let children = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                i.snap
                    .processes
                    .into_iter()
                    .filter(|p| p.agent_path != i.snap.root_agent)
                    .map(|p| (fk.clone(), p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    view().child(when(
        move || !children().is_empty(),
        move || {
            card()
                .p(px(12.0))
                .gap(px(8.0))
                .child(
                    row()
                        .child(small("Active & Child Agent Processes"))
                        .child(view().flex_1())
                        .child(button("View Graph  ⌘G", Tone::Quiet, move || {
                            store.stage_tab.set(StageTab::Graph)
                        })),
                )
                .child(each(children, Clone::clone, move |proc_item, _| {
                    let (_, p) = proc_item.get();
                    let target = p.agent_path.clone();
                    row()
                        .gap(px(8.0))
                        .p(px(8.0))
                        .rounded(px(8.0))
                        .bg(ink::well())
                        .border_1()
                        .border_color(ink::line())
                        .child(mono(format!("#{}", p.pid)))
                        .child(body(p.title))
                        .child(caption(p.isolation))
                        .child(status(move || p.status.clone()))
                        .child(view().flex_1())
                        .child(button("Dive in", Tone::Plain, move || {
                            if let Some(key) = store.focus.get_untracked() {
                                store.focus_agent(&key, target.clone());
                            }
                        }))
                }))
        },
    ))
}

fn lost_banner(store: Store) -> View {
    view().child(when(
        move || matches!(store.focused().map(|i| i.link), Some(Link::Lost(_))),
        move || {
            card()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .p(px(12.0))
                .child(body(move || match store.focused().map(|i| i.link) {
                    Some(Link::Lost(reason)) => format!("Disconnected — {reason}"),
                    _ => String::new(),
                }))
                .child(view().flex_1())
                .child(button("Reattach", Tone::Plain, move || {
                    if let Some(key) = store.focus.get_untracked() {
                        store.reattach(&key);
                    }
                }))
        },
    ))
}

fn notice_banner(store: Store) -> View {
    view().child(when(
        move || store.focused().and_then(|i| i.snap.notice).is_some(),
        move || {
            let is_error = move || {
                store
                    .focused()
                    .and_then(|i| i.snap.notice)
                    .is_some_and(|n| n.is_error)
            };
            card()
                .border_color(move || {
                    if is_error() {
                        ink::danger()
                    } else {
                        ink::wait()
                    }
                })
                .bg(move || {
                    if is_error() {
                        hexa(0xa8321e10)
                    } else {
                        hexa(0xb26b0010)
                    }
                })
                .gap(px(4.0))
                .p(px(12.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            text(move || {
                                store
                                    .focused()
                                    .and_then(|i| i.snap.notice)
                                    .map(|n| n.kind.to_uppercase())
                                    .unwrap_or_default()
                            })
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if is_error() {
                                    ink::danger()
                                } else {
                                    ink::wait()
                                }
                            }),
                        )
                        .child(view().flex_1()),
                )
                .child(body(move || {
                    store
                        .focused()
                        .and_then(|i| i.snap.notice)
                        .map(|n| n.message)
                        .unwrap_or_default()
                }))
        },
    ))
}

fn plan(store: Store) -> View {
    let steps = move || store.focused().map(|i| i.snap.plan).unwrap_or_default();
    view().child(when(
        move || !steps().is_empty(),
        move || {
            card()
                .p(px(14.0))
                .gap(px(6.0))
                .child(small("Plan"))
                .child(each(
                    steps,
                    |s: &PlanStep| s.content.clone(),
                    |step, _| {
                        body(move || {
                            let s = step.get();
                            format!("{}  {}", plan_glyph(&s.status), s.content)
                        })
                        .text_size(px(13.0))
                    },
                ))
        },
    ))
}

fn transcript(store: Store) -> View {
    let messages = move || {
        store
            .focused()
            .map(|i| {
                let scope = format!("{}|{}", i.key(), i.agent_path());
                i.snap
                    .messages
                    .into_iter()
                    .enumerate()
                    .map(|(idx, m)| (scope.clone(), idx, m))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    column()
        .gap(px(18.0))
        .child(when(
            move || messages().is_empty(),
            || small("Nothing here yet. Whatever you send also appears in the terminal."),
        ))
        .child(each(
            messages,
            |(scope, idx, m): &(String, usize, Message)| (scope.clone(), *idx, content_hash(m)),
            |m, _| message_row(m.get().2),
        ))
        .child(when(
            move || store.focused().is_some_and(|i| !i.live.is_empty()),
            move || {
                text_view()
                    .markdown(move || {
                        let live = store.focused().map(|i| i.live).unwrap_or_default();
                        Some(SharedString::from(format!("{live} ▍")))
                    })
                    .options(MarkdownOptions {
                        streaming: true,
                        ..Default::default()
                    })
                    .selectable(true)
            },
        ))
        .child(actions(store))
}

fn message_row(message: Message) -> View {
    match message.role {
        Role::Assistant => {
            let v = view().child(
                text_view()
                    .markdown(Some(SharedString::from(message.text)))
                    .selectable(true),
            );
            tactile::reveal(v, 0.0, 4.0, None, tactile::MESSAGE_MS, false)
        }
        role => view().flex().flex_row().justify_end().child(
            view()
                .max_w(px(560.0))
                .px(px(14.0))
                .py(px(9.0))
                .rounded(px(12.0))
                .bg(ink::well())
                .border_1()
                .border_color(ink::line())
                .child(
                    text(if role == Role::Command {
                        format!("! {}", message.text)
                    } else {
                        message.text
                    })
                    .text_size(px(14.0))
                    .text_color(ink::text())
                    .selectable(true),
                ),
        ),
    }
}

/// Action receipts collapse to one line until asked for.
fn actions(store: Store) -> View {
    let list = move || {
        store
            .focused()
            .map(|i| {
                let n = i.snap.actions.len();
                i.snap.actions[n.saturating_sub(12)..].to_vec()
            })
            .unwrap_or_default()
    };
    view().child(when(
        move || !list().is_empty(),
        move || {
            column()
                .gap(px(6.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_press(move || store.actions_open.update(|o| *o = !*o))
                        .child(caption(move || {
                            if store.actions_open.get() {
                                "▾"
                            } else {
                                "▸"
                            }
                        }))
                        .child(small(move || {
                            let items = list();
                            let running = items.iter().filter(|a| a.running()).count();
                            match running {
                                0 => format!("{} actions", items.len()),
                                n => format!("{} actions · {n} running", items.len()),
                            }
                        })),
                )
                .child(when(
                    move || store.actions_open.get(),
                    move || {
                        let inner = column().gap(px(4.0)).child(each(
                            list,
                            |a: &ActionReceipt| a.id.clone(),
                            |a, _| {
                                row()
                                    .child(mono(move || {
                                        let a = a.get();
                                        let glyph = if a.running() { "●" } else { "✓" };
                                        format!("{glyph} {}", a.title)
                                    }))
                                    .child(view().flex_1())
                                    .child(caption(move || a.get().status))
                            },
                        ));
                        let box_view = card()
                            .p(px(10.0))
                            .child(tactile::stagger_content(inner, 60.0, 120.0));
                        tactile::reveal(box_view, 0.0, -6.0, None, tactile::EXPAND_MS, true)
                    },
                ))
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

/// Decisions + composer, docked at the bottom of the reading column.
fn dock(store: Store) -> View {
    reading(
        column()
            .gap(px(10.0))
            .pb(px(18.0))
            .child(each(
                move || focused_attention(store),
                Clone::clone,
                move |a, _| decision(store, a.get()),
            ))
            .child(composer(store)),
    )
}

/// A decision: what is asked and the owner's choices up front; why, scope and
/// the namespace source behind "Details".
fn decision(store: Store, attention: Attention) -> View {
    let request = attention.request.clone();
    let id = attention.identity();
    let details_id = id.clone();
    let toggle_id = id.clone();
    let mut head = column()
        .gap(px(4.0))
        .child(
            row()
                .gap(px(6.0))
                .child(
                    view()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded(px(4.0))
                        .bg(ink::klein()),
                )
                .child(
                    text("Waiting for you")
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::klein()),
                ),
        )
        .child(
            body(request.title.clone())
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD),
        );
    if let Some(detail) = &request.detail {
        head = head.child(body(detail.clone()).text_color(ink::muted()));
    }
    if let Some(q) = &request.question
        && !q.prompt.is_empty()
        && Some(&q.prompt) != request.detail.as_ref()
    {
        head = head.child(body(q.prompt.clone()).text_color(ink::muted()));
    }

    let reason = request.reason.clone();
    let capability = request.capability.clone();
    let source = attention.source.clone();
    let raw_kind = request.raw_kind.clone();
    let details = when(
        move || store.details_open.get().as_deref() == Some(details_id.as_str()),
        move || {
            let mut d = column().gap(px(4.0));
            if let Some(reason) = &reason {
                d = d.child(small(format!("Why · {reason}")));
            }
            if let Some(capability) = &capability {
                d = d.child(small(format!("Capability · {capability}")));
            }
            let inner = d
                .child(small(format!("Kind · {raw_kind}")))
                .child(path(source.clone()));
            let well = column()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(ink::well())
                .shadow(sunken())
                .child(tactile::stagger_content(inner, 60.0, 120.0));
            tactile::reveal(well, 0.0, -6.0, None, tactile::EXPAND_MS, true)
        },
    );

    let mut choices = row().gap(px(8.0));
    if !request.answerable_here() {
        choices = choices
            .child(small(
                "This form has several fields — answer it in the terminal.",
            ))
            .child(view().flex_1())
            .child(button("Open in terminal", Tone::Plain, move || {
                store.copy_attach()
            }));
    } else if request.kind == RequestKind::Confirmation {
        choices = choices.child(view().flex_1());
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
    } else {
        for (wire, label) in request.quick_answers() {
            let attention = attention.clone();
            choices = choices.child(button(label, Tone::Plain, move || {
                store.respond(&attention, &wire)
            }));
        }
        let submit = attention.clone();
        let send = attention.clone();
        choices = choices
            .child(
                view()
                    .flex_1()
                    .h(px(28.0))
                    .px(px(10.0))
                    .justify_center()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(ink::line_strong())
                    .bg(ink::card())
                    .shadow(sunken())
                    .child(
                        input()
                            .placeholder("Or type an answer")
                            .value(move || store.answer_draft.get())
                            .on_change(move |v: &str| store.answer_draft.set(v.to_string()))
                            .on_submit(move |v: &str| store.respond(&submit, v)),
                    ),
            )
            .child(button("Answer", Tone::Primary, move || {
                let answer = store.answer_draft.get_untracked();
                store.respond(&send, &answer)
            }));
    }

    let decision_card = card()
        .border_color(hex_klein_line())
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
        .child(choices);
    tactile::reveal(decision_card, 0.0, 10.0, Some(0.98), tactile::CARD_MS, true)
}

fn hex_klein_line() -> Hsla {
    crate::components::hexa(0x002fa74d)
}

fn composer(store: Store) -> View {
    let running = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.activity == Activity::Running)
    };
    view()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(14.0))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::card())
        .shadow(floating())
        .child(
            input()
                .multiline(true)
                .submit_behavior(SubmitBehavior::Submit)
                .placeholder("Ask, or give the next task…")
                .caret_color(ink::klein())
                .value(move || store.draft.get())
                .on_change(move |v: &str| store.draft.set(v.to_string()))
                .on_submit(move |_: &str| store.submit(false)),
        )
        .child(divider_h())
        .child(
            row()
                .child(path(move || {
                    let Some(i) = store.focused() else {
                        return String::new();
                    };
                    let mut s = format!("→ {}/io/input", i.agent_path());
                    if i.snap.queue_pending > 0 {
                        s.push_str(&format!(" · {} queued", i.snap.queue_pending));
                    }
                    s
                }))
                .child(view().flex_1())
                .child(caption(move || {
                    if running() {
                        "↩ queue · Steer sends now"
                    } else {
                        "↩ send · ⇧↩ newline"
                    }
                }))
                .child(when(running, move || {
                    button_sized("Steer", Tone::Plain, BtnSize::Md, move || {
                        store.submit(true)
                    })
                }))
                .child(button_sized(
                    "Send",
                    Tone::Primary,
                    BtnSize::Md,
                    move || store.submit(false),
                )),
        )
}
