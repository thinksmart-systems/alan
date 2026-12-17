//! Main pane: the Root-First conversation
//! stage (collapsed action summaries, subagent rows, honest Handoff Receipts)
//! and the keyboard-first Composer.

use std::path::{Path, PathBuf};

use nsh_base::{MarkdownOptions, text_view};
use nsh_core::element::input;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::ActionOutcome;
use nsh_ui_sdk::{
    AgentChoice, AutocompletePartsConfig, ButtonParts, ButtonPartsConfig, InputParts,
    InputPartsConfig, PopoverPartsConfig, TriggerConfig, use_autocomplete_parts, use_button_parts,
    use_input_parts, use_layer_stack, use_part, use_popover_parts,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::avatar;
use crate::cli_bridge::WorkstreamDto;
use crate::components::*;
use crate::host_runner::Posture;
use crate::model::{
    ActionReceipt, Activity, BranchInfo, Message, MountChip, PlanStep, Role, TurnTelemetry,
    compact_cost, compact_ms, compact_tokens, content_hash, is_passing_branch_check, plan_glyph,
};
use crate::state::{
    Attention, ConfirmedSubmitTarget, DrawerTab, Instance, Link, SettingsTab, StageTab, Store,
    preview,
};
use crate::{tactile, tape_view};

const READING: f32 = 776.0;

fn submit_composer_or_slash(store: Store) {
    let draft = store.draft.get_untracked();
    if run_local_slash_command(store, &draft) {
        return;
    }
    store.submit(false);
}

/// Registers Composer, Mount Chip, and Stage Editor semantic controls.
pub(crate) fn register_canvas_controls(store: Store) {
    let _ = use_input_parts(
        InputPartsConfig::new(
            ids::COMPOSER_DRAFT,
            "Composer Draft",
            move || untracked(|| store.draft.try_get()).unwrap_or_default(),
            move |next| {
                store.draft.set(next.to_string());
                Ok(())
            },
        )
        .section("Composer")
        .on_clear(move || {
            store.draft.set(String::new());
            Ok(())
        }),
    );

    fn non_empty_str_field<'a>(
        obj: &'a serde_json::Map<String, Value>,
        key: &str,
    ) -> Option<&'a str> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    type ConfirmedSubmitRequest = (ConfirmedSubmitTarget, String, Vec<(PathBuf, bool)>);

    fn parse_confirmed_submit_args(args: &[Value]) -> Result<ConfirmedSubmitRequest, String> {
        let obj = args.first().and_then(Value::as_object).ok_or(
            "confirmed submit requires `{ prompt, instance_key, agent, mounts? }` or `{ prompt, project_key, mounts? }`",
        )?;
        let prompt = obj
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or("confirmed submit requires non-empty `prompt`")?;
        let target = match (
            non_empty_str_field(obj, "instance_key"),
            non_empty_str_field(obj, "agent"),
            non_empty_str_field(obj, "project_key"),
        ) {
            (Some(k), Some(a), None) => ConfirmedSubmitTarget::Instance {
                instance_key: k.into(),
                agent: a.into(),
            },
            (None, None, Some(p)) => ConfirmedSubmitTarget::Project {
                project_key: p.into(),
            },
            _ => {
                return Err(
                    "confirmed submit requires either `{ instance_key, agent }` or `{ project_key }`"
                        .into(),
                );
            }
        };
        let mut mounts = Vec::new();
        match obj.get("mounts") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let mount_obj = item
                        .as_object()
                        .ok_or("confirmed submit `mounts` entries must be objects")?;
                    let path = non_empty_str_field(mount_obj, "path")
                        .ok_or("confirmed submit mount entry requires non-empty `path`")?;
                    let rw = match mount_obj.get("rw") {
                        None => false,
                        Some(Value::Bool(b)) => *b,
                        Some(_) => return Err("confirmed submit mount `rw` must be boolean".into()),
                    };
                    mounts.push((PathBuf::from(path), rw));
                }
            }
            Some(_) => return Err("confirmed submit `mounts` must be an array".into()),
        }
        Ok((target, prompt.into(), mounts))
    }

    fn parse_explicit_path_arg(args: &[Value], field: &str) -> Result<PathBuf, String> {
        let raw = match args.first() {
            Some(Value::Object(obj)) => non_empty_str_field(obj, field),
            Some(Value::String(s)) => Some(s.trim()).filter(|v| !v.is_empty()),
            _ => None,
        };
        raw.map(PathBuf::from)
            .ok_or_else(|| format!("expected non-empty `{field}`"))
    }

    fn parse_mount_chip_toggle_args(args: &[Value]) -> Result<(PathBuf, bool), String> {
        let path = parse_explicit_path_arg(args, "path")?;
        let rw = match args.first() {
            Some(Value::Object(obj)) => obj.get("rw").and_then(Value::as_bool),
            _ => args.get(1).and_then(Value::as_bool),
        }
        .ok_or_else(|| "expected explicit boolean `rw` target mode".to_string())?;
        Ok((path, rw))
    }

    for (id, label, steer, prompt) in [
        (
            ids::COMPOSER_SUBMIT,
            "Submit Prompt",
            false,
            "Submit prompt to Alan agent?",
        ),
        (
            ids::COMPOSER_STEER,
            "Steer Agent",
            true,
            "Steer active Alan agent with prompt?",
        ),
    ] {
        let _ = use_button_parts(
            ButtonPartsConfig::with_args(id, label, move |_ctx, args| {
                let (target, prompt_text, mount_specs) = match parse_confirmed_submit_args(args) {
                    Ok(parsed) => parsed,
                    Err(msg) => return ActionOutcome::Error(msg),
                };
                let mounts = untracked(|| store.build_mount_chips(&mount_specs));
                match untracked(|| store.submit_confirmed(target, prompt_text, steer, mounts)) {
                    Ok(()) => ActionOutcome::Ok,
                    Err(msg) => ActionOutcome::Error(msg),
                }
            })
            .section("Composer")
            .confirm(prompt)
            .on_ui_press(move || {
                if steer {
                    store.submit(true);
                } else {
                    submit_composer_or_slash(store);
                }
                Ok(())
            }),
        );
    }

    for (id, label, continue_queue) in [
        (ids::COMPOSER_INTERRUPT, "Interrupt Agent", false),
        (ids::COMPOSER_CONTINUE_QUEUE, "Continue Queued Input", true),
    ] {
        let _ = use_button_parts(
            ButtonPartsConfig::with_args(id, label, move |_, _| {
                if untracked(|| store.focus.try_get()).flatten().is_none() {
                    return ActionOutcome::Error("no active agent session".into());
                }
                if continue_queue {
                    store.continue_queue();
                } else {
                    store.interrupt();
                }
                ActionOutcome::Ok
            })
            .section("Composer")
            .on_ui_press(move || {
                if continue_queue {
                    store.continue_queue();
                } else {
                    store.interrupt();
                }
                Ok(())
            }),
        );
    }

    for (id, label, is_toggle, confirm_msg) in [
        (
            ids::MOUNT_CHIP_TOGGLE,
            "Toggle Mount Access",
            true,
            "Change host mount access mode (RO/RW)?",
        ),
        (
            ids::MOUNT_CHIP_REMOVE,
            "Remove Mount Chip",
            false,
            "Remove host mount chip from composer?",
        ),
    ] {
        let _ = use_button_parts(
            ButtonPartsConfig::with_args(id, label, move |_, args| {
                let (path, ok) = if is_toggle {
                    let (path, rw) = match parse_mount_chip_toggle_args(args) {
                        Ok(parsed) => parsed,
                        Err(msg) => return ActionOutcome::Error(msg),
                    };
                    let changed = untracked(|| store.set_mount_chip_rw(&path, rw));
                    (path, changed)
                } else {
                    let path = match parse_explicit_path_arg(args, "path") {
                        Ok(p) => p,
                        Err(msg) => return ActionOutcome::Error(msg),
                    };
                    let removed = untracked(|| store.remove_mount_chip_exact(&path));
                    (path, removed)
                };
                if !ok {
                    return ActionOutcome::Error(format!(
                        "mount chip `{}` is not attached",
                        path.display()
                    ));
                }
                ActionOutcome::Ok
            })
            .section("Mounts")
            .confirm(confirm_msg)
            .on_ui_press(|| Ok(())),
        );
    }

    let _ = use_button_parts(
        ButtonPartsConfig::new(ids::STAGE_OPEN_EDITOR, "Open in Editor", move || {
            store.open_in_editor();
            Ok(())
        })
        .section("Stage"),
    );
}

pub fn render(store: Store) -> View {
    let has_target = move || store.has_focused() || store.focused_project().is_some();
    let show_dock = move || has_target() && store.stage_tab.get() == StageTab::Conversation;

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Conversation,
            move || stage_conversation(store),
        ))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Tape,
            move || tape_view::render(store),
        ))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Changes,
            move || crate::changes_view::render(store),
        ))
        .child(when(show_dock, move || dock(store)))
}

/// Centered reading column (`max_w 776px`).
pub fn reading(child: impl IntoElement) -> View {
    view()
        .flex()
        .flex_row()
        .justify_center()
        .px(px(24.0))
        .child(
            view()
                .flex_1()
                .max_w(px(READING))
                .min_w(px(0.0))
                .child(child),
        )
}

fn user_messages(i: &Instance) -> usize {
    i.snap
        .messages
        .iter()
        .filter(|m| matches!(m.role, Role::User | Role::Command))
        .count()
}

/// A live session nobody has talked to yet: boot-time actions do not count.
fn is_empty_live_session(i: &Instance, has_live: bool) -> bool {
    i.link == Link::Live
        && i.snap.activity != Activity::Running
        && user_messages(i) == 0
        && !i.snap.messages.iter().any(|m| m.role == Role::Assistant)
        && !has_live
        && i.writes.is_empty()
        && i.snap.requests.is_empty()
}

fn stage_conversation(store: Store) -> View {
    let end = element_ref();
    let at_bottom = signal(true);
    let last_seen = std::rc::Rc::new(std::cell::RefCell::new(
        None::<(String, usize, usize, usize)>,
    ));
    effect(move || {
        let live_len = store.focused_live_len();
        let cur = store.with_focused(|i| {
            (
                i.key().to_string(),
                i.snap.messages.len(),
                live_len,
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

    let has_focus = move || store.has_focused();
    let has_project = move || store.focused_project().is_some();
    let is_empty = computed(move || {
        let has_live = store.focused_has_live();
        store
            .with_focused(|i| is_empty_live_session(i, has_live))
            .unwrap_or(false)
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
                    .gap(px(16.0))
                    .py(px(18.0))
                    .child(when(
                        move || !has_focus() && has_project(),
                        move || project_launchpad(store),
                    ))
                    .child(when(has_focus, move || {
                        column()
                            .gap(px(0.))
                            .child(lost_banner(store))
                            .child(notice_banner(store))
                            .child(when(
                                move || is_empty.get(),
                                crate::desktop::empty_conversation,
                            ))
                            .child(when(
                                move || !is_empty.get(),
                                move || {
                                    column()
                                        .gap(px(0.))
                                        .child(plan(store))
                                        .child(process_receipts(store))
                                        .child(transcript(store))
                                        .child(handoff_receipt(store))
                                },
                            ))
                    })),
            )),
    )
}

const STARTERS: [(&str, &str, &str); 3] = [
    (
        "Map the codebase",
        "Architecture, key modules and how to run the tests",
        "Explore this repository and summarize its architecture, key modules, and how to run tests.",
    ),
    (
        "Review work in progress",
        "Working tree status and recent commits",
        "Check git status and recent changes, and summarize what is currently in progress.",
    ),
    (
        "Plan the next change",
        "Scope a feature, refactor or fix before touching code",
        "Help me plan my next feature or fix in this project. Ask me what I want to build first.",
    ),
];

fn starter_row(
    store: Store,
    title_text: &'static str,
    summary: &'static str,
    prompt: &'static str,
) -> View {
    let draft_ref = use_part::<InputParts>(ids::COMPOSER_DRAFT).map(|p| p.input_ref());
    row()
        .px(px(12.0))
        .py(px(10.0))
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            store.draft.set(prompt.to_string());
            if let Some(r) = &draft_ref {
                r.focus();
            }
        })
        .child(
            column()
                .gap(px(2.0))
                .flex_1()
                .child(body(title_text).font_weight(FontWeight::MEDIUM))
                .child(small(summary)),
        )
        .child(caption("Use"))
}

fn project_launchpad(store: Store) -> View {
    let starting_banner = when(
        move || store.is_starting_selected_project(),
        move || {
            row()
                .p(px(12.0))
                .gap(px(8.0))
                .rounded(px(R_MD))
                .bg(ink::warn_wash)
                .child(status_dot(8.0, ink::wait))
                .child(body("Starting a session for this project…"))
                .child(view().flex_1())
                .child(caption("Your message will be sent when it is ready"))
        },
    );

    let is_missing = move || store.focused_project().is_some_and(|p| !p.path_exists());
    let active_ws_count = move || {
        store
            .focused_project()
            .map(|p| p.streams.iter().filter(|s| s.state != "archived").count())
            .unwrap_or(0)
    };
    let unread_count = move || {
        store
            .focused_project()
            .map(|p| p.unread_inbox_count)
            .unwrap_or(0)
    };

    let header = column()
        .gap(px(4.0))
        .pt(px(24.0))
        .child(display("New session"))
        .child(path(move || {
            store
                .focused_project()
                .map(|p| p.canonical_root_path.display().to_string())
                .unwrap_or_default()
        }));

    let missing_card = card()
        .p(px(16.0))
        .gap(px(12.0))
        .border_color(ink::danger)
        .child(title("This folder no longer exists"))
        .child(small(
            "Remove it from your projects, or open another folder.",
        ))
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized(
                    "Remove Project",
                    Tone::Danger,
                    BtnSize::Sm,
                    move || store.request_unbind(),
                ))
                .child(button_sized(
                    "Open Another Folder…",
                    Tone::Plain,
                    BtnSize::Sm,
                    move || store.pick_project(),
                )),
        );

    let mut starters = card().overflow_hidden();
    for (n, (t, summary, prompt)) in STARTERS.iter().enumerate() {
        if n > 0 {
            starters = starters.child(divider_h());
        }
        starters = starters.child(starter_row(store, t, summary, prompt));
    }

    let ready_body = column()
        .gap(px(16.0))
        .child(when(
            move || active_ws_count() > 0 || unread_count() > 0,
            move || {
                row()
                    .gap(px(8.0))
                    .child(small(move || {
                        let ws = active_ws_count();
                        let unread = unread_count();
                        let mut parts = Vec::new();
                        if ws > 0 {
                            parts
                                .push(format!("{ws} workstream{}", if ws == 1 { "" } else { "s" }));
                        }
                        if unread > 0 {
                            parts.push(format!("{unread} unread inbox updates"));
                        }
                        parts.join(" · ")
                    }))
                    .child(view().flex_1())
                    .child(when(
                        move || unread_count() > 0,
                        move || {
                            button_sized("Open Inbox", Tone::Quiet, BtnSize::Xs, move || {
                                store.open_drawer(DrawerTab::Mnt);
                            })
                        },
                    ))
            },
        ))
        .child(section("Suggested"))
        .child(starters);

    column()
        .gap(px(24.0))
        .child(header)
        .child(starting_banner)
        .child(when(is_missing, move || missing_card.clone()))
        .child(when(move || !is_missing(), move || ready_body.clone()))
}

/// Live child Agent Processes, one row each; click to focus.
fn process_receipts(store: Store) -> View {
    let children = computed(move || {
        store
            .with_focused(|i| {
                let fk = i.key().to_string();
                let active_agent = i.agent_path();
                i.snap
                    .processes
                    .iter()
                    .filter(|p| p.agent_path != i.snap.root_agent && p.status != "exited")
                    .map(|p| {
                        let mut row = p.clone();
                        row.status = i.agent_status(&p.agent_path).into();
                        (fk.clone(), active_agent.clone(), row)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    view().child(when(
        move || !children.with(Vec::is_empty),
        move || {
            column()
                .gap(px(8.0))
                .child(section("Subagents"))
                .child(card().overflow_hidden().child(each(
                    move || children.get(),
                    |(fk, cur, p)| {
                        (
                            fk.clone(),
                            cur.clone(),
                            p.agent_path.clone(),
                            p.title.clone(),
                            p.status.clone(),
                        )
                    },
                    move |proc_item, idx| {
                        let (fk, cur, p) = proc_item.get();
                        let target = p.agent_path.clone();
                        let seed = p.agent_path.clone();
                        let p_status = p.status.clone();
                        let p_status_badge = p.status.clone();
                        let active = cur == p.agent_path;
                        let title_text = if p.title.trim().is_empty() {
                            "Process".to_string()
                        } else {
                            p.title.clone()
                        };
                        let pid_tip = format!("Process #{} · {}", p.pid, p.agent_path);
                        column()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, divider_h))
                            .child(
                                row()
                                    .px(px(12.0))
                                    .h(px(40.0))
                                    .gap(px(10.0))
                                    .cursor_pointer()
                                    .tooltip(crate::desktop::hint(pid_tip))
                                    .bg(move || {
                                        if active {
                                            ink::accent_wash()
                                        } else {
                                            ink::clear()
                                        }
                                    })
                                    .hover(|s| s.bg(ink::hover()))
                                    .on_press(move || store.reveal_process(&fk, &target))
                                    .child(avatar::agent_avatar(
                                        seed,
                                        move || p_status.clone(),
                                        16.0,
                                    ))
                                    .child(
                                        body(title_text).font_weight(FontWeight::MEDIUM).truncate(),
                                    )
                                    .child(view().flex_1())
                                    .child(status(move || p_status_badge.clone()))
                                    .child(caption(if active { "Viewing" } else { "Open" })),
                            )
                    },
                )))
        },
    ))
}

fn lost_banner(store: Store) -> View {
    view().child(when(
        move || {
            store
                .with_focused(|i| matches!(i.link, Link::Lost(_)))
                .unwrap_or(false)
        },
        move || {
            card()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .p(px(12.0))
                .child(body(move || {
                    store
                        .with_focused(|i| match &i.link {
                            Link::Lost(reason) => format!("Disconnected — {reason}"),
                            _ => String::new(),
                        })
                        .unwrap_or_default()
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
    let notice = computed(move || store.with_focused(|i| i.snap.notice.clone()).flatten());
    let is_error = move || notice.with(|n| n.as_ref().is_some_and(|n| n.is_error));
    let accent = move || {
        if is_error() {
            ink::danger()
        } else {
            ink::wait()
        }
    };
    view().child(when(
        move || notice.with(Option::is_some),
        move || {
            card()
                .border_color(accent)
                .bg(move || {
                    if is_error() {
                        ink::danger_wash()
                    } else {
                        ink::warn_wash()
                    }
                })
                .gap(px(4.0))
                .p(px(12.0))
                .child(
                    section(move || {
                        notice.with(|n| n.as_ref().map(|n| n.kind).unwrap_or_default())
                    })
                    .text_color(accent),
                )
                .child(body(move || {
                    notice.with(|n| n.as_ref().map(|n| n.message.clone()).unwrap_or_default())
                }))
        },
    ))
}

fn plan(store: Store) -> View {
    let steps = computed(move || {
        store
            .with_focused(|i| i.snap.plan.clone())
            .unwrap_or_default()
    });
    view().child(when(
        move || !steps.with(Vec::is_empty),
        move || {
            card()
                .p(px(16.0))
                .gap(px(6.0))
                .child(section("Plan"))
                .child(each(
                    move || steps.get(),
                    |s: &PlanStep| s.content.clone(),
                    |step, _| {
                        body(move || {
                            let s = step.get();
                            format!("{}  {}", plan_glyph(&s.status), s.content)
                        })
                    },
                ))
        },
    ))
}

fn transcript(store: Store) -> View {
    let messages = computed(move || {
        store
            .with_focused(|i| {
                let scope = format!("{}|{}", i.key(), i.snap.agent);
                i.snap
                    .messages
                    .iter()
                    .enumerate()
                    .map(|(idx, m)| (scope.clone(), idx, m.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let pending_messages = computed(move || {
        store
            .with_focused(|i| {
                i.writes
                    .iter()
                    .filter(|w| {
                        w.agent == i.snap.agent
                            && w.creation.is_none()
                            && !w.preview.trim().is_empty()
                            && !i.snap.tape_inputs.contains(&w.id)
                    })
                    .map(|w| (w.id.clone(), w.preview.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    column()
        .gap(px(18.0))
        .px(px(17.))
        .child(when(
            move || {
                messages.with(Vec::is_empty)
                    && pending_messages.with(Vec::is_empty)
                    && store.has_focused()
                    && !store.focused_has_live()
            },
            || small("No messages yet."),
        ))
        .child(each(
            move || messages.get(),
            |(scope, idx, m): &(String, usize, Message)| (scope.clone(), *idx, content_hash(m)),
            move |m, _| message_row(m.get().2, Some(store)),
        ))
        .child(each(
            move || pending_messages.get(),
            |(id, _): &(String, String)| id.clone(),
            |item, _| {
                let (_, preview_text) = item.get();
                column()
                    .gap(px(4.0))
                    .opacity(0.72)
                    .child(message_row(
                        Message {
                            role: if preview_text.trim_start().starts_with('!') {
                                Role::Command
                            } else {
                                Role::User
                            },
                            command_id: None,
                            output: None,
                            text: preview_text,
                        },
                        None,
                    ))
                    .child(caption("sending…"))
            },
        ))
        .child(when(
            move || store.focused_has_live(),
            move || {
                text_view()
                    .markdown(move || {
                        let live = store.focused_live();
                        Some(SharedString::from(format!("{live} ▍")))
                    })
                    .text_size(px(ts::READING))
                    .line_height(px(23.56))
                    .letter_spacing(px(-0.13))
                    .options(MarkdownOptions {
                        streaming: true,
                        ..Default::default()
                    })
                    .selectable(true)
            },
        ))
        .child(kept_work::receipts(store))
        .child(actions(store))
}

mod kept_work;

mod approvals;
pub(crate) use approvals::approval_control;
mod message;
pub(crate) use message::{message_row, usage_readout};

fn is_read_only_action(name: &str) -> bool {
    const RO: &[&str] = &[
        "read",
        "read_file",
        "cat",
        "ls",
        "list",
        "list_dir",
        "glob",
        "grep",
        "find",
        "search",
        "stat",
        "inspect",
        "view",
        "git_status",
        "git_diff",
        "git_log",
    ];
    RO.contains(&name.trim().to_ascii_lowercase().as_str())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ActionGroup {
    id: String,
    read_only: bool,
    items: Vec<ActionReceipt>,
}

fn action_group_key(entry: &(String, ActionGroup)) -> (String, String, u64) {
    let (scope, g) = entry;
    (scope.clone(), g.id.clone(), content_hash(g))
}

fn group_actions(actions: Vec<ActionReceipt>) -> Vec<ActionGroup> {
    let mut groups: Vec<ActionGroup> = Vec::new();
    for action in actions {
        let ro = !action.running() && is_read_only_action(&action.name);
        if let Some(last) = groups.last_mut()
            && last.read_only == ro
        {
            last.items.push(action);
            continue;
        }
        groups.push(ActionGroup {
            id: action.id.clone(),
            read_only: ro,
            items: vec![action],
        });
    }
    groups
}

/// Adjacent read-only tool actions collapse into concise `Action Summary` disclosures.
fn actions(store: Store) -> View {
    let expanded_group = signal::<Option<String>>(None);
    let groups = computed(move || {
        store
            .with_focused(|i| {
                let scope = format!("{}|{}", i.key(), i.agent_path());
                let snap = &i.snap;
                let inline = snap.messages.iter().filter_map(|m| m.output.as_ref());
                let raw = snap.actions[snap.actions.len().saturating_sub(16)..]
                    .iter()
                    .filter(|a| !inline.clone().any(|(id, _, _)| id == &a.id))
                    .filter(|a| !snap.completed.iter().any(|item| item.action_id == a.id))
                    .cloned()
                    .collect();
                group_actions(raw)
                    .into_iter()
                    .map(|g| (scope.clone(), g))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });

    view().child(when(
        move || !groups.with(Vec::is_empty),
        move || {
            column().gap(px(6.0)).child(each(
                move || groups.get(),
                action_group_key,
                move |item, _| {
                    let (scope, g) = item.get();
                    let gid = format!("{scope}|{}", g.id);
                    let toggle_gid = gid.clone();
                    let is_ro = g.read_only;
                    let running = g.items.iter().filter(|a| a.running()).count();
                    let label = if is_ro {
                        format!(
                            "Read {} {}",
                            g.items.len(),
                            if g.items.len() == 1 { "item" } else { "items" }
                        )
                    } else if running > 0 {
                        format!("{} actions · {running} running", g.items.len())
                    } else {
                        format!(
                            "{} {}",
                            g.items.len(),
                            if g.items.len() == 1 {
                                "action"
                            } else {
                                "actions"
                            }
                        )
                    };
                    let items_for_list = g.items.clone();
                    let check_gid = gid.clone();
                    let check_gid_arrow = gid.clone();
                    let is_open = move || {
                        expanded_group.get().as_deref() == Some(check_gid.as_str())
                            || (!is_ro && store.actions_open.get())
                    };

                    column()
                        .gap(px(4.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .on_press(move || {
                                    expanded_group.update(|cur| {
                                        *cur = if cur.as_deref() == Some(toggle_gid.as_str()) {
                                            None
                                        } else {
                                            Some(toggle_gid.clone())
                                        };
                                    });
                                })
                                .child(caption(move || {
                                    if expanded_group.get().as_deref()
                                        == Some(check_gid_arrow.as_str())
                                        || (!is_ro && store.actions_open.get())
                                    {
                                        "▾"
                                    } else {
                                        "▸"
                                    }
                                }))
                                .child(small(label)),
                        )
                        .child(when(is_open, move || {
                            let mut inner = column().gap(px(4.0));
                            for a in &items_for_list {
                                let glyph = a.glyph();
                                inner = inner.child(
                                    row()
                                        .gap(px(8.0))
                                        .child(
                                            mono_small(format!("{glyph} {}", a.title)).truncate(),
                                        )
                                        .child(view().flex_1())
                                        .child(caption(a.status.clone())),
                                );
                            }
                            let box_view = card()
                                .p(px(10.0))
                                .child(tactile::stagger_content(inner, 60.0, 120.0));
                            tactile::reveal(box_view, 0.0, -6.0, None, tactile::EXPAND_MS, true)
                        }))
                },
            ))
        },
    ))
}

fn has_completed_work(i: &Instance) -> bool {
    let t = &i.snap.telemetry;
    i.snap.messages.iter().any(|m| m.role == Role::Assistant)
        || !i.snap.branches.is_empty()
        || !i.snap.actions.is_empty()
        || t.turns.is_some_and(|n| n > 0)
        || t.tool_count.is_some_and(|n| n > 0)
        || !t.executed_commands.is_empty()
}

fn is_check_or_test_command(cmd: &str) -> bool {
    // Only label simple invocations. A successful compound shell script
    // says nothing about an individual check it mentioned or recovered from.
    if !cmd
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" -_./:=".contains(&b))
    {
        return false;
    }
    let mut args = cmd.split_ascii_whitespace();
    matches!(
        (args.next(), args.next()),
        (Some("cargo"), Some("test" | "check" | "clippy"))
            | (
                Some("just" | "make"),
                Some("test" | "check" | "lint" | "quality")
            )
            | (Some("npm" | "pnpm" | "yarn" | "go" | "swift"), Some("test"))
            | (Some("pytest" | "vitest" | "jest"), _)
    )
}

fn normalize_check_command(cmd: &str) -> String {
    cmd.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_proof_chips(branches: &[BranchInfo], actions: &[ActionReceipt]) -> Vec<String> {
    let mut proofs = Vec::new();
    if let Some(b) = crate::model::selected_candidate(branches)
        && let Some(checks) = &b.checks_summary
    {
        for part in checks.split(['·', ';', '\n']) {
            let trimmed = part.trim();
            if !trimmed.is_empty()
                && is_passing_branch_check(trimmed)
                && !proofs.iter().any(|p| p == trimmed)
            {
                proofs.push(trimmed.to_string());
            }
        }
    }

    if !branches.is_empty() {
        proofs.truncate(4);
        return proofs;
    }

    // Track current-turn check outcomes chronologically so a newer non-ok result
    // invalidates any earlier ok result for the same check command.
    let mut latest_checks: Vec<(String, String)> = Vec::new();
    for a in actions.iter().filter(|a| a.in_current_turn) {
        let Some(cmd) = a
            .command
            .as_deref()
            .filter(|cmd| is_check_or_test_command(cmd))
        else {
            if !is_read_only_action(&a.name) {
                latest_checks.clear();
            }
            continue;
        };
        let key = normalize_check_command(cmd);
        latest_checks.retain(|(existing, _)| existing != &key);
        if a.succeeded() {
            latest_checks.push((key, preview(cmd, 36)));
        }
    }
    for (_, short) in latest_checks {
        if !proofs.iter().any(|p| p == &short) {
            proofs.push(short);
        }
    }
    proofs.truncate(4);
    proofs
}

fn telemetry_cells(t: &TurnTelemetry) -> Vec<(&'static str, String)> {
    [
        ("elapsed", t.elapsed_ms.map(compact_ms)),
        ("turn in", t.input_tokens.map(compact_tokens)),
        ("turn out", t.output_tokens.map(compact_tokens)),
        ("turn cache", t.cache_tokens.map(compact_tokens)),
        ("turn cost", t.cost_usd.map(compact_cost)),
        ("turns", t.turns.map(|v| v.to_string())),
        ("tools", t.tool_count.map(|v| v.to_string())),
        ("backing", t.isolation.map(|iso| iso.label().to_string())),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|val| (k, val)))
    .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct HandoffReceiptData {
    source_key: String,
    tape_hash: u64,
    agent_path: String,
    verdict: String,
    activity: Activity,
    proofs: Vec<String>,
    branch: Option<BranchInfo>,
    cells: Vec<(&'static str, String)>,
    commands: Vec<String>,
    can_rollback: bool,
}

fn build_handoff_receipt(i: &Instance, has_live: bool) -> Option<HandoffReceiptData> {
    if i.link != Link::Live
        || !i.snap_current()
        || i.snap.child_issue.is_some()
        || !matches!(i.snap.activity, Activity::Idle | Activity::Paused)
        || has_live
        || user_messages(i) == 0
        || !has_completed_work(i)
    {
        return None;
    }
    if i.snap.messages.last().is_some_and(|m| m.output.is_some())
        && crate::model::selected_candidate(&i.snap.branches).is_none()
    {
        return None;
    }
    let primary_branch = crate::model::selected_candidate(&i.snap.branches).cloned();
    let verdict = primary_branch
        .as_ref()
        .and_then(|b| b.summary.clone())
        .or_else(|| {
            i.snap
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::Assistant)
                .map(|m| preview(&m.text, 92))
        })
        .unwrap_or_else(|| "Turn activity".into());
    let proofs = collect_proof_chips(&i.snap.branches, &i.snap.actions);
    let cells = telemetry_cells(&i.snap.telemetry);
    let commands = i.snap.telemetry.executed_commands.clone();
    let can_rollback = i
        .snap
        .tape_frames
        .iter()
        .any(|f| f.kind == crate::model::TapeKind::Input && f.rollback_turns.is_some());
    Some(HandoffReceiptData {
        tape_hash: i.snap.tape_hash,
        source_key: i.key().to_string(),
        agent_path: i.agent_path(),
        verdict,
        activity: i.snap.activity,
        proofs,
        branch: primary_branch,
        cells,
        commands,
        can_rollback,
    })
}

fn handoff_receipt_key(data: &HandoffReceiptData) -> (String, String, u64) {
    (
        data.source_key.clone(),
        data.agent_path.clone(),
        content_hash(data),
    )
}

fn handoff_receipt(store: Store) -> View {
    view().child(each(
        move || {
            let has_live = store.focused_has_live();
            store
                .with_focused(|i| build_handoff_receipt(i, has_live))
                .flatten()
                .into_iter()
                .collect::<Vec<_>>()
        },
        handoff_receipt_key,
        move |item, _| {
            let HandoffReceiptData {
                source_key,
                agent_path,
                tape_hash,
                verdict,
                activity,
                proofs,
                branch,
                cells,
                commands,
                can_rollback,
                ..
            } = item.get();
            let commands_open = signal(false);

            let (status_led_color, status_label) = match activity {
                Activity::Paused => (ink::wait(), "Paused"),
                _ => (ink::run(), "Turn idle"),
            };

            let mut receipt = card().mt(px(12.)).p(px(16.)).gap(px(10.)).child(
                row()
                    .child(body(verdict).min_w(px(0.)).flex_1().truncate().font_weight(FontWeight::MEDIUM))
                    .child(status_dot(7., move || status_led_color))
                    .child(caption(status_label)),
            );

            if !proofs.is_empty() {
                let mut proof_row = row().gap(px(6.0));
                for p in proofs {
                    let label = if branch.is_some() {
                        format!("✓ {p}")
                    } else {
                        format!("Local command · {p} · completed")
                    };
                    proof_row = proof_row.child(tag_toned(label, ink::run, ink::run_wash));
                }
                receipt = receipt.child(proof_row);
            }

            // Topology-agnostic Delivery Anchor
            let anchor = match &branch {
                Some(b) => {
                    let mut anchor_row = row()
                        .gap(px(8.0))
                        .child(caption(format!("Selected · {}", b.delivery.label())))
                        .child(mono_small(b.name.clone()).text_color(ink::text));
                    if let Some(base) = &b.base {
                        anchor_row = anchor_row.child(caption(format!("from {base}")));
                    }
                    if let Some(ws_ref) = &b.workspace_ref {
                        anchor_row = anchor_row.child(path(ws_ref.clone()));
                    }
                    if let Some(diff_sum) = &b.diff_summary {
                        anchor_row =
                            anchor_row.child(mono(diff_sum.clone()).text_color(ink::muted));
                    }
                    if let Some(bk) = b.backing_kind {
                        let (label, is_fb) = crate::changes_view::backing_display(Some(bk));
                        anchor_row = anchor_row.child(if is_fb {
                            tag_toned(label, ink::wait, ink::warn_wash)
                        } else {
                            tag(label)
                        });
                    }
                    anchor_row
                }
                None => row().gap(px(8.0)).child(caption("No confirmed delivery")),
            };
            receipt = receipt.child(anchor);

            // Tabular Machine Telemetry Footer Strip
            if !cells.is_empty() || !commands.is_empty() {
                let mut strip = row()
                    .gap(px(16.0))
                    .flex_wrap();
                for (k, v) in cells {
                    strip = strip.child(
                        row()
                            .gap(px(4.0))
                            .child(caption(k))
                            .child(mono_small(v).text_color(ink::text)),
                    );
                }
                strip = strip.child(view().flex_1());
                if !commands.is_empty() {
                    let cmd_count = commands.len();
                    strip = strip.child(button_sized(
                        move || {
                            if commands_open.get() {
                                format!("Commands ({cmd_count}) ▾")
                            } else {
                                format!("Commands ({cmd_count}) ▸")
                            }
                        },
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || commands_open.update(|v| *v = !*v),
                    ));
                }
                receipt = receipt.child(hairline()).child(strip);
            }

            if !commands.is_empty() {
                let cmd_list = commands.clone();
                receipt = receipt.child(when(
                    move || commands_open.get(),
                    move || {
                        let mut box_col = column()
                            .p(px(12.0))
                            .gap(px(4.0))
                            .rounded(px(R_SM))
                            .bg(ink::well);
                        for cmd in &cmd_list {
                            box_col = box_col.child(mono_small(format!("$ {cmd}")));
                        }
                        box_col
                    },
                ));
            }

            // Quiet Secondary Actions: Diff | Rewind context | Open ↗
            let mut actions_row = row().justify_end().flex_wrap().gap(px(6.)).child(button_sized(
                "Diff",
                Tone::Quiet,
                BtnSize::Xs,
                move || {
                    store.stage_tab.set(StageTab::Changes);
                },
            ));
            if can_rollback {
                let boot = source_key.clone();
                let agent = agent_path.clone();
                actions_row = actions_row.child(button_sized(
                    "Rewind context",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        let boot = boot.clone();
                        let agent = agent.clone();
                        store.request_confirm(
                            "Rewind last turn?",
                            "Rewinds in-memory conversation context by 1 turn; workspace files are not reverted.",
                            "Rewind -1 turn",
                            move || {
                                let target =
                                    store.confirm_tape(&boot, &agent, &format!("{tape_hash:016x}"));
                                if let Err(reason) = target
                                    .and_then(|_| store.rollback_instance_turns(&boot, &agent, 1))
                                {
                                    store.toast.set(Some((reason, false)));
                                }
                            },
                        );
                    },
                ));
            }
            let open_editor_btn = if let Some(ed) = use_part::<ButtonParts>(ids::STAGE_OPEN_EDITOR)
            {
                ed.bind_trigger(button_sized_view("Open ↗", Tone::Quiet, BtnSize::Xs))
            } else {
                button_sized("Open ↗", Tone::Quiet, BtnSize::Xs, move || {
                    store.open_in_editor()
                })
            };
            actions_row = actions_row.child(open_editor_btn);

            receipt.child(hairline()).child(actions_row)
        },
    ))
}

fn focused_attention(store: Store) -> Vec<Attention> {
    let Some((key, agent)) = store.with_focused(|i| (i.key().to_string(), i.agent_path())) else {
        return Vec::new();
    };
    store
        .attention()
        .into_iter()
        .filter(|a| a.key == key && a.agent == agent)
        .collect()
}

/// Decisions + composer, docked at the bottom of the reading column.
fn dock(store: Store) -> View {
    reading(
        column()
            .gap(px(8.0))
            .pb(px(4.))
            .on_file_drop(move |ev: &FileDropEvent| {
                handle_dropped_files(store, &ev.uris);
            })
            .child(each(
                move || focused_attention(store),
                Clone::clone,
                move |a, _| crate::decision::render(store, a.get()),
            ))
            .child(composer(store)),
    )
}

pub fn decode_file_url(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let raw_path = if let Some(rest) = without_query.strip_prefix("file://localhost/") {
        format!("/{rest}")
    } else if let Some(rest) = without_query.strip_prefix("file:///") {
        format!("/{rest}")
    } else if without_query.starts_with('/') {
        without_query.to_string()
    } else {
        return None;
    };
    let mut bytes = Vec::with_capacity(raw_path.len());
    let raw_bytes = raw_path.as_bytes();
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%' && i + 2 < raw_bytes.len() {
            let hex = std::str::from_utf8(&raw_bytes[i + 1..i + 3]).ok()?;
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed_path = if decoded.len() > 1 {
        decoded.trim_end_matches('/')
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(trimmed_path))
}

fn handle_dropped_files(store: Store, uris: &[String]) {
    for uri in uris {
        if let Some(path) = decode_file_url(uri) {
            store.add_mount_chip(path, false);
        }
    }
}

const SLASH_COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("/model", "Switch model or provider routing", "Core", "⌘,"),
    ("/posture", "Set approvals for new chats", "Core", "▾"),
    ("/stop", "Stop the active run", "Core", "Esc"),
    ("/discard", "Discard queued follow-up prompts", "Core", "✕"),
    ("/mount", "Mount a host folder (RO)", "Workspace", "⌘⇧M"),
    ("/project", "Switch bound project", "Workspace", "⌘O"),
    ("/new", "Start a new chat", "Workspace", "⌘N"),
    ("/tape", "Show the tape and checkpoints", "Workspace", "⌘T"),
    ("/diff", "Show changes", "Workspace", "⌘D"),
    (
        "/attach",
        "Copy terminal attach command",
        "Workspace",
        "⌘⇧C",
    ),
    ("/memory", "Inspect persistent memory", "Extensions", "⌘,"),
    ("/resume", "Browse session history", "Extensions", "hist"),
    ("/settings", "Open Settings tile", "Extensions", "⌘,"),
];

fn slash_popover_items(store: Store, draft: &str) -> Vec<(String, String, String, String)> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') {
        return Vec::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("/posture ") {
        let q = rest.trim();
        return Posture::ALL
            .into_iter()
            .filter(|p| p.label().to_ascii_lowercase().contains(q) || p.to_wire().contains(q))
            .map(|p| {
                (
                    format!("/posture {}", p.label().to_ascii_lowercase()),
                    p.description().into(),
                    "Approvals".into(),
                    p.label().into(),
                )
            })
            .collect();
    }
    if let Some(rest) = lower.strip_prefix("/project ") {
        let q = rest.trim();
        return store.projects.with(|list| {
            list.iter()
                .filter(|p| q.is_empty() || p.display_name().to_ascii_lowercase().contains(q))
                .take(8)
                .map(|p| {
                    (
                        format!("/project {}", p.project_key),
                        p.canonical_root_path.display().to_string(),
                        "Project".into(),
                        p.display_name(),
                    )
                })
                .collect()
        });
    }
    if trimmed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let mut out: Vec<(String, String, String, String)> = SLASH_COMMANDS
        .iter()
        .filter(|(cmd, _, _, _)| cmd.starts_with(&lower))
        .map(|&(c, d, g, h)| (c.into(), d.into(), g.into(), h.into()))
        .collect();
    store.packages.with(|pkgs| {
        for pkg in pkgs.iter().filter(|p| p.export_kind == "skill") {
            for skill_id in &pkg.skills {
                let cmd = format!("/{skill_id}");
                if cmd.to_ascii_lowercase().starts_with(&lower) {
                    let desc = format!("{} ({})", pkg.id, pkg.state);
                    out.push((cmd, desc, "Skill".into(), format!("${skill_id}")));
                }
            }
        }
    });
    out.truncate(12);
    out
}

fn run_local_slash_command(store: Store, raw_cmd: &str) -> bool {
    let trimmed = raw_cmd.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(arg) = lower.strip_prefix("/posture ") {
        if let Some(p) = Posture::ALL
            .into_iter()
            .find(|p| p.label().eq_ignore_ascii_case(arg.trim()) || p.to_wire() == arg.trim())
        {
            store.default_posture.set(p);
            store.persist_prefs();
            store.draft.set(String::new());
            store
                .toast
                .set(Some((format!("New chats: {}", p.label()), true)));
            return true;
        }
        return false;
    }
    if let Some(arg) = trimmed.strip_prefix("/project ") {
        let key = arg.trim();
        if !key.is_empty() {
            store.select_project(key);
            store.draft.set(String::new());
            return true;
        }
    }
    match lower.as_str() {
        "/mount" => store.open_mount_picker(),
        "/project" => store.draft.set("/project ".into()),
        "/posture" => store.draft.set("/posture ".into()),
        "/model" => store.open_settings_tab(SettingsTab::Routing),
        "/memory" => store.open_settings_tab(SettingsTab::Memory),
        "/resume" => store.browse_active(crate::desktop::HISTORY),
        "/settings" => store.open_settings(),
        "/new" => store.new_view(),
        "/tape" => store.stage_tab.set(StageTab::Tape),
        "/diff" => store.stage_tab.set(StageTab::Changes),
        "/attach" => store.copy_attach(),
        "/discard" => store.discard_queue(),
        "/stop" => store.interrupt(),
        _ => return false,
    }
    if !matches!(lower.as_str(), "/project" | "/posture") {
        store.draft.set(String::new());
    }
    true
}

fn last_whitespace_end(draft: &str) -> usize {
    draft
        .rfind(char::is_whitespace)
        .and_then(|i| draft[i..].chars().next().map(|ch| i + ch.len_utf8()))
        .unwrap_or(0)
}

fn active_at_mention(draft: &str) -> Option<&str> {
    let last_ws = last_whitespace_end(draft);
    let token = &draft[last_ws..];
    token.strip_prefix('@')
}

fn replace_active_at_mention(draft: &str, replacement: &str) -> String {
    let last_ws = last_whitespace_end(draft);
    format!("{}@{} ", &draft[..last_ws], replacement)
}

fn project_mention_candidates(
    root: Option<&Path>,
    streams: &[WorkstreamDto],
    chips: &[MountChip],
    query: &str,
) -> Vec<(String, &'static str)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let mut push = |label: String, kind: &'static str| {
        if (q.is_empty() || label.to_ascii_lowercase().contains(&q))
            && !out.iter().any(|(existing, _)| existing == &label)
        {
            out.push((label, kind));
        }
    };

    for chip in chips {
        push(chip.display_name(), chip.mode_label());
    }
    for s in streams {
        push(s.name.clone(), "stream");
    }
    if let Some(dir) = root
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut paths = Vec::new();
        for entry in entries.filter_map(Result::ok).take(48) {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                paths.push((format!("{name}/"), "dir"));
                if let Ok(sub_entries) = std::fs::read_dir(&p) {
                    for sub in sub_entries.filter_map(Result::ok).take(16) {
                        let sub_name = sub.file_name().to_string_lossy().into_owned();
                        if !sub_name.starts_with('.') {
                            let suffix = if sub.path().is_dir() { "/" } else { "" };
                            paths.push((format!("{name}/{sub_name}{suffix}"), "file"));
                        }
                    }
                }
            } else {
                paths.push((name, "file"));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel, kind) in paths {
            push(rel, kind);
        }
    }
    out.truncate(6);
    out
}

fn modal_or_substage_active(store: Store) -> bool {
    store.confirm_quit.get_untracked()
        || store.confirm_action.with_untracked(Option::is_some)
        || store.desktop.delegation.get_untracked()
        || store.workstream_form_open.get_untracked()
        || store.mount_picker_open.get_untracked()
        || store.open_prompt.get_untracked().is_some()
        || store.palette_open.get_untracked()
        || store.settings_open.get_untracked()
        || store.yield_inspect_open.get_untracked()
        || store.stage_tab.get_untracked() != StageTab::Conversation
}

fn mount_chip_view(
    store: Store,
    chip: MountChip,
    active_chip_path: Signal<Option<PathBuf>>,
) -> View {
    let toggle_path = chip.path.clone();
    let remove_path = chip.path.clone();
    let (mode_fg, mode_bg) = if chip.read_write {
        (ink::wait(), ink::warn_wash())
    } else {
        (ink::muted(), ink::select())
    };
    row()
        .gap(px(6.0))
        .h(px(24.0))
        .pl(px(8.0))
        .pr(px(4.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
        .child(
            row()
                .gap(px(6.0))
                .cursor_pointer()
                .on_press(move || {
                    active_chip_path.set(Some(toggle_path.clone()));
                    store.toggle_mount_chip_rw(&toggle_path);
                })
                .child(mono_small(chip.display_name()).text_color(ink::text))
                .child(tag_toned(chip.mode_label(), mode_fg, mode_bg)),
        )
        .child(
            view()
                .w(px(18.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || store.remove_mount_chip(&remove_path))
                .child(caption("✕")),
        )
}

fn popover_item_row() -> View {
    row()
        .px(px(8.0))
        .h(px(28.0))
        .rounded(px(R_SM))
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
}

fn popover_card(child: impl IntoElement) -> View {
    card()
        .p(px(4.0))
        .gap(px(2.0))
        .shadow(floating())
        .child(child)
}

fn composer(store: Store) -> View {
    let draft_parts = use_part::<InputParts>(ids::COMPOSER_DRAFT);
    let submit_parts = use_part::<ButtonParts>(ids::COMPOSER_SUBMIT);
    let steer_parts = use_part::<ButtonParts>(ids::COMPOSER_STEER);
    let interrupt_parts = use_part::<ButtonParts>(ids::COMPOSER_INTERRUPT);
    let input_ref = draft_parts
        .as_ref()
        .map_or_else(element_ref, InputParts::input_ref);
    let active_chip_path = signal::<Option<PathBuf>>(None);
    let last_target_key = signal::<Option<String>>(None);
    effect(move || {
        let cur_key = store
            .with_focused(|i| i.key().to_string())
            .or_else(|| store.focused_project().map(|p| p.project_key));
        let changed = last_target_key.with_untracked(|prev| *prev != cur_key);
        if changed {
            last_target_key.set(cur_key);
            if !modal_or_substage_active(store) {
                input_ref.focus();
            }
        }
    });

    let running = computed(move || {
        store
            .with_focused(|i| i.snap.activity == Activity::Running)
            .unwrap_or(false)
    });
    let is_cmd = move || store.draft.get().trim_start().starts_with('!');

    on_key_with(
        "mod+enter",
        KeyOptions {
            when: When::Always,
            over_focused: OverFocused::Always,
            ..Default::default()
        },
        move |_| {
            if modal_or_substage_active(store) {
                return;
            }
            let draft = store.draft.get_untracked();
            if run_local_slash_command(store, &draft) {
                return;
            }
            let is_running = store
                .with_focused_untracked(|i| i.snap.activity == Activity::Running)
                .unwrap_or(false);
            store.submit(is_running);
        },
    );

    // Escape cascade is unified globally through `AgentLayerStack` (`crate::handle_escape`).
    // Global `Tab` is deliberately NOT hijacked for mount RO/RW toggling; users click the explicit badge.

    let chips_row = when(
        move || !store.mount_chips.with(Vec::is_empty),
        move || {
            row()
                .gap(px(6.0))
                .flex_wrap()
                .child(each(
                    move || store.mount_chips.get(),
                    |c: &MountChip| (c.path.clone(), c.read_write),
                    move |item, _| mount_chip_view(store, item.get(), active_chip_path),
                ))
                .child(view().flex_1())
                .child(caption("Click badge to switch RO/RW"))
        },
    );

    let slash_dismissed_for: Signal<Option<String>> = signal(None);
    let mention_dismissed_for: Signal<Option<String>> = signal(None);
    let packages_requested = std::cell::Cell::new(false);
    effect(move || {
        let cur = store.draft.get();
        if cur.trim_start().starts_with('/')
            && store.packages.with_untracked(Vec::is_empty)
            && !packages_requested.replace(true)
        {
            store.refresh_packages();
        }
        for dismissed in [slash_dismissed_for, mention_dismissed_for] {
            if dismissed.with_untracked(|d| d.as_deref().is_some_and(|prev| prev != cur)) {
                dismissed.set(None);
            }
        }
    });

    let _autocomplete_parts = use_autocomplete_parts(
        AutocompletePartsConfig::with_triggers(
            "composer.autocomplete",
            "Composer Slash & Mention Autocomplete",
            vec![TriggerConfig::new('/'), TriggerConfig::new('@')],
        )
        .section("Composer"),
    );
    let slash_hints = move || {
        let draft = store.draft.get();
        if slash_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str())) {
            return Vec::new();
        }
        slash_popover_items(store, &draft)
    };
    let slash_open = move || !slash_hints().is_empty();
    let slash_popover = when(slash_open, move || {
        popover_card(each(
            slash_hints,
            |(cmd, _, group, _): &(String, String, String, String)| (cmd.clone(), group.clone()),
            move |item, _| {
                let (cmd, desc, group, hint) = item.get();
                let is_skill = group == "Skill";
                let exec_cmd = cmd.clone();
                popover_item_row()
                    .on_press(move || {
                        if !run_local_slash_command(store, &exec_cmd) {
                            store.draft.set(if is_skill {
                                format!("${} ", exec_cmd.trim_start_matches('/'))
                            } else {
                                format!("{exec_cmd} ")
                            });
                        }
                        input_ref.focus();
                    })
                    .child(mono(cmd))
                    .child(small(desc).truncate())
                    .child(view().flex_1())
                    .child(caption(group))
                    .child(kbd(hint))
            },
        ))
    });

    let at_mentions_cache: Signal<Vec<(String, &'static str)>> = signal(Vec::new());
    let mention_scan_gen = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let last_mention_key = std::rc::Rc::new(std::cell::RefCell::new(
        None::<(String, Option<PathBuf>, Vec<String>, Vec<(PathBuf, bool)>)>,
    ));
    {
        let mention_scan_gen = mention_scan_gen.clone();
        let last_mention_key = last_mention_key.clone();
        effect(move || {
            let draft = store.draft.get();
            let dismissed = mention_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str()));
            let Some(query) = (!dismissed)
                .then(|| active_at_mention(&draft).map(str::to_string))
                .flatten()
            else {
                *last_mention_key.borrow_mut() = None;
                let _ = at_mentions_cache.try_set(Vec::new());
                return;
            };
            let root = store
                .with_focused(|i| i.project_dir.clone())
                .flatten()
                .or_else(|| store.focused_project().map(|p| p.canonical_root_path));
            let streams = store
                .focused_project()
                .map(|p| p.streams)
                .unwrap_or_default();
            let chips = store.mount_chips.get();
            let scan_key = (
                query.clone(),
                root.clone(),
                streams.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                chips
                    .iter()
                    .map(|c| (c.path.clone(), c.read_write))
                    .collect::<Vec<_>>(),
            );
            if last_mention_key.borrow().as_ref() == Some(&scan_key) {
                return;
            }
            *last_mention_key.borrow_mut() = Some(scan_key);
            let next_gen = mention_scan_gen.get().wrapping_add(1);
            mention_scan_gen.set(next_gen);
            let _ = at_mentions_cache.try_set(Vec::new());
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let found = project_mention_candidates(root.as_deref(), &streams, &chips, &query);
                let _ = tx.send(found);
            });
            let scan_gen_done = mention_scan_gen.clone();
            spawn(async move {
                if let Ok(found) = rx.await
                    && scan_gen_done.get() == next_gen
                {
                    let _ = at_mentions_cache.try_set(found);
                }
            });
        });
    }
    let at_mentions = move || {
        let draft = store.draft.get();
        if mention_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str()))
            || active_at_mention(&draft).is_none()
        {
            return Vec::new();
        }
        at_mentions_cache.get()
    };
    let mention_open = move || !at_mentions().is_empty();
    let mention_popover = when(mention_open, move || {
        popover_card(each(
            at_mentions,
            |(rel, kind): &(String, &'static str)| (rel.clone(), *kind),
            move |item, _| {
                let (rel, kind) = item.get();
                let insert_rel = rel.clone();
                popover_item_row()
                    .on_press(move || {
                        store.draft.update(|d| {
                            *d = replace_active_at_mention(d, &insert_rel);
                        });
                        input_ref.focus();
                    })
                    .child(mono(format!("@{rel}")))
                    .child(view().flex_1())
                    .child(caption(kind))
            },
        ))
    });

    if let Some(stack) = use_layer_stack() {
        let reg = |id: &'static str,
                   open: Box<dyn Fn() -> bool + Send + Sync>,
                   dismissed: Signal<Option<String>>| {
            stack.register_layer_with_getter(
                id,
                move || untracked(&*open),
                true,
                move |_| {
                    let _ = dismissed.try_set(Some(store.draft.get_untracked()));
                },
            );
        };
        reg(
            "composer.slash_popover",
            Box::new(slash_open),
            slash_dismissed_for,
        );
        reg(
            "composer.mention_popover",
            Box::new(mention_open),
            mention_dismissed_for,
        );
    }

    let submit_action = move || submit_composer_or_slash(store);
    let draft_input = {
        let inp = input()
            .auto_focus(true)
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .h(px(40.))
            .font_family(move || draft_font(&store.draft.get()))
            .text_size(move || px(if is_cmd() { ts::CODE } else { ts::READING }))
            .placeholder(move || {
                if running.get() {
                    "Queue a message, or ⌘↩ to steer…"
                } else {
                    "Ask Alan, or type / for actions…"
                }
            })
            .caret_color(ink::accent())
            .value(move || store.draft.get())
            .on_submit(move |_: &str| submit_action());
        if let Some(p) = &draft_parts {
            p.bind_text_input(inp)
        } else {
            inp.element_ref(&input_ref)
                .on_change(move |v: &str| store.draft.set(v.to_string()))
        }
    };

    let run_controls = {
        let submit_parts = submit_parts.clone();
        let steer_parts = steer_parts.clone();
        let interrupt_parts = interrupt_parts.clone();
        move |(is_running, has_text): (bool, bool)| {
            let bound = |parts: &Option<ButtonParts>, control: View, fallback: fn(Store)| {
                if let Some(p) = parts {
                    p.bind_trigger(control)
                } else {
                    control.on_press(move || fallback(store))
                }
            };
            if is_running {
                let mut controls = row().gap(px(4.));
                if has_text {
                    controls = controls
                        .child(bound(
                            &submit_parts,
                            button_sized_view("Queue", Tone::Quiet, BtnSize::Xs)
                                .tooltip(crate::desktop::hint("Queue for the next turn  ↩")),
                            submit_composer_or_slash,
                        ))
                        .child(bound(
                            &steer_parts,
                            button_sized_view("Steer", Tone::Quiet, BtnSize::Xs)
                                .tooltip(crate::desktop::hint("Steer this turn  ⌘↩")),
                            |s| s.submit(true),
                        ));
                }
                controls.child(bound(
                    &interrupt_parts,
                    row()
                        .w(px(32.))
                        .h(px(32.))
                        .bg(ink::text)
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(crate::desktop::hint("Stop  Esc"))
                        .child(view().w(px(10.)).h(px(10.)).bg(ink::card)),
                    |s| s.interrupt(),
                ))
            } else {
                let send = send_control(
                    move || !has_text,
                    move || {
                        if is_cmd() {
                            "Run command  ↩"
                        } else {
                            "Send  ↩"
                        }
                    },
                );
                if has_text {
                    bound(&submit_parts, send, submit_composer_or_slash)
                } else {
                    send
                }
            }
        }
    };

    column()
        .gap(px(4.))
        .child(slash_popover)
        .child(mention_popover)
        .child(crate::submissions::status(store))
        .child(when(
            move || store.parked_count() > 0,
            move || {
                row()
                    .gap(px(8.0))
                    .child(caption(move || {
                        format!("Saved drafts · {}", store.parked_count())
                    }))
                    .child(button_sized(
                        "Next draft",
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || store.next_draft(),
                    ))
            },
        ))
        .child(
            composer_frame()
                .on_file_drop(move |ev: &FileDropEvent| {
                    handle_dropped_files(store, &ev.uris);
                })
                .child(chips_row)
                .child(view().px(px(16.)).pt(px(13.)).pb(px(9.)).child(draft_input))
                .child(
                    composer_tools()
                        .child(project_tool(
                            move || {
                                store
                                    .with_focused(|i| i.project_name.clone())
                                    .flatten()
                                    .unwrap_or_else(|| "Mount".into())
                            },
                            "Mount a folder  ⇧⌘M",
                            move || store.open_mount_picker(),
                        ))
                        .child(view().flex_1())
                        .child(when(
                            move || !running.get() || store.draft.with(|s| s.trim().is_empty()),
                            move || model_tool(store, is_cmd, true),
                        ))
                        .child(view().flex_shrink_0().child(each(
                            move || {
                                vec![(running.get(), store.draft.with(|s| !s.trim().is_empty()))]
                            },
                            |r: &(bool, bool)| *r,
                            move |r, _| run_controls(r.get()),
                        ))),
                ),
        )
        .child(
            row()
                .pr(px(8.))
                .gap(px(4.))
                .child(approval_control(store, true))
                .child(small(move || {
                    if is_cmd()
                        || store
                            .with_focused(|i| {
                                i.snap
                                    .messages
                                    .last()
                                    .is_some_and(|m| m.role == Role::Command)
                            })
                            .unwrap_or(false)
                    {
                        "·   Local command"
                    } else {
                        ""
                    }
                }))
                .child(message::usage_footer(store)),
        )
}

#[cfg(test)]
mod tests;
