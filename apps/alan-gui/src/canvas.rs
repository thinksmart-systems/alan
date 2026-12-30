//! Main pane: the Root-First conversation
//! stage (collapsed action summaries, honest Handoff Receipts)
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
use crate::state::{ConfirmedSubmitTarget, Instance, Link, SettingsTab, StageTab, Store, preview};
use crate::{tactile, tape_view};

const READING: f32 = 776.0;

/// Send, Queue and attachment recovery must agree on ordinary path questions.
pub(crate) fn is_composer_command(text: &str) -> bool {
    text.trim_start().starts_with('!') || local_slash_command(text).is_some()
}

fn run_local_slash_command(store: Store, raw_cmd: &str) -> bool {
    match local_slash_command(raw_cmd) {
        None => return false,
        Some(LocalSlash::Complete(prefix)) => {
            store.draft.set(prefix.into());
            return true;
        }
        Some(LocalSlash::Run(action)) => action(&store),
        Some(LocalSlash::Project(key)) => store.select_project(key),
        Some(LocalSlash::SetPosture(p)) => {
            store.default_posture.set(p);
            store.persist_prefs();
            store
                .toast
                .set(Some((format!("New chats: {}", p.label()), true)));
        }
    }
    store.draft.set(String::new());
    true
}

fn submit_composer_or_slash(store: Store, steer: bool) {
    if !store.composer_in_view(None) {
        return;
    }
    let draft = store.draft.get_untracked();
    if !draft.trim().is_empty() {
        let domain = store.active_memory_domain();
        if store.has_due_memory_brief(&domain) {
            store.dismiss_memory_brief(domain);
        }
    }
    if run_local_slash_command(store, &draft) {
        return;
    }
    // Pin receipt tracking to the same routing choice as the wire payload.
    let (intent, _) = alan_agent_protocol::parse_input_prefix(draft.trim_start());
    let mode = alan_agent_protocol::InputMode::for_send(intent, steer);
    store.submit(mode == alan_agent_protocol::InputMode::Steer);
}

/// Registers Composer, Mount Chip, and Stage Editor semantic controls.
pub(crate) fn register_canvas_controls(store: Store) {
    let draft_parts = use_input_parts(
        InputPartsConfig::new(
            ids::COMPOSER_DRAFT,
            "Composer Draft",
            move || untracked(|| store.draft.try_get()).unwrap_or_default(),
            move |next| {
                store.mark_composer_typing();
                let scope = chips::live_scope_key(store);
                let prev = store.draft.get_untracked();
                store
                    .draft
                    .set(chips::apply_draft_input(store, &scope, &prev, next));
                Ok(())
            },
        )
        .section("Composer")
        .on_clear(move || {
            let scope = chips::live_scope_key_untracked(store);
            let prev = store.draft.get_untracked();
            store
                .draft
                .set(chips::apply_draft_input(store, &scope, &prev, ""));
            Ok(())
        }),
    );

    // Keep the shared input ref alive when individual tiles are replaced.
    let _ = draft_parts.input_ref();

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
            "Send now",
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
                submit_composer_or_slash(store, steer);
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
                ActionOutcome::Error("Use the Agent window or authorized aP connection".into())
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

pub fn render(store: Store, reading_position: Signal<Option<f32>>) -> View {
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
            move || stage_conversation(store, reading_position),
        ))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Tape,
            move || tape_view::render(store),
        ))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Context,
            move || crate::inspector::render_context(store),
        ))
        .child(when(
            move || has_target() && store.stage_tab.get() == StageTab::Usage,
            move || crate::inspector::render_usage(store),
        ))
        .child(when(show_dock, move || dock(store)))
}

fn calm_sibling_status(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "" | "idle" | "sleeping" => String::new(),
        "switching" | "attaching" | "starting" | "starting…" | "starting..." => {
            "Connecting…".into()
        }
        "working" | "running" | "busy" => "Working…".into(),
        "needs you" | "yield" | "paused" | "waiting" => "Waiting for approval".into(),
        "disconnected" | "lost" => "Disconnected".into(),
        "exited" => "Exited".into(),
        "unavailable" => "Unavailable".into(),
        "error" | "paused_error" | "failed" => "Attention needed".into(),
        _ => {
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

/// Read-only projection for a second Agent tile when another Agent tile owns
/// the live composer; preserves messages and any unsent draft without a ghost toolbar.
pub(crate) fn sibling_view(
    height: impl Fn(&str) -> Points + Copy + 'static,
    reading_position: Option<f32>,
    messages: impl Fn() -> Vec<Message> + Copy + 'static,
    status: impl Fn() -> String + Copy + 'static,
    draft: impl Fn() -> String + Copy + 'static,
    live: impl Fn() -> String + Copy + 'static,
    activate: impl Fn() + Copy + 'static,
) -> View {
    let has_draft = move || !draft().trim().is_empty();
    let draft_height = move || height(&draft());
    let draft_preview = when(has_draft, move || {
        reading(
            column().gap(px(0.)).pb(px(10.)).child(
                composer_frame().child(
                    composer_text().pb(px(8.)).child(
                        view()
                            .h(draft_height)
                            .overflow_hidden()
                            .child(text(draft).text_size(px(ts::READING)).text_color(ink::text)),
                    ),
                ),
            ),
        )
    });
    let status_label = move || calm_sibling_status(&status());
    // Clamping a shorter preview must not overwrite the live reading position.
    let preview = reading_scroll(element_ref(), signal(reading_position), false);
    column()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .on_press(activate)
        .child(
            preview.flex_1().min_h(px(0.)).child(reading(
                column()
                    .py(px(12.))
                    .gap(px(12.))
                    .child(when(
                        move || messages().is_empty() && status_label().is_empty(),
                        crate::desktop::empty_conversation,
                    ))
                    .child(when(
                        move || messages().is_empty() && !status_label().is_empty(),
                        move || {
                            column()
                                .pt(px(96.))
                                .items_center()
                                .child(small(status_label))
                        },
                    ))
                    .child(each(
                        move || messages().into_iter().enumerate().collect::<Vec<_>>(),
                        |(n, m): &(usize, Message)| (*n, content_hash(m)),
                        |m, _| message_row(m.get().1, None),
                    ))
                    .child(body(live)),
            )),
        )
        .child(draft_preview)
}

/// Centered reading column (`max_w 776px`).
pub fn reading(child: impl IntoElement) -> View {
    view()
        .flex()
        .flex_row()
        .justify_center()
        .px(px(14.0))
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

/// A tile follows the tail (None) until the user scrolls back. NSH reports
/// layout and motion together, including the first layout after a remount.
pub(crate) fn reading_scroll(
    end: ElementRef,
    position: Signal<Option<f32>>,
    jumping: bool,
) -> Scroll {
    let previous = stored(None::<f32>);
    let pending = stored(std::collections::VecDeque::<f32>::new());
    watch_scroll(
        move || end.node(),
        move |ev| {
            if ev.size.height.0 <= 0. {
                return;
            }
            let bottom = (ev.content_size.height.0 - ev.size.height.0).max(0.);
            let target = position.get_untracked().unwrap_or(bottom).min(bottom);
            let y = ev.offset.y.0.max(0.);
            let moved = previous.replace(Some(y)).map_or(jumping, |last| last != y);
            // Native scroll reports can lag behind streaming layouts or coalesce
            // several commands. Retire every command up through the reported one.
            if moved
                && !pending.with(|offsets| {
                    let Some(i) = offsets.iter().position(|p| (*p - y).abs() <= 0.5) else {
                        return false;
                    };
                    offsets.drain(..=i);
                    true
                })
            {
                position.set((y + 48. < bottom).then_some(y));
            } else if (target - y).abs() > 0.5 && pending.with(|p| p.back() != Some(&target)) {
                pending.with(|p| p.push_back(target));
                end.scroll_to(point(px(0.), px(target)), false);
            }
        },
    );
    scroll().element_ref(&end)
}

fn stage_conversation(store: Store, position: Signal<Option<f32>>) -> View {
    let end = element_ref();
    let has_focus = move || store.has_focused();
    let has_project = move || store.focused_project().is_some();
    let is_empty = computed(move || {
        let has_live = store.focused_has_live();
        store
            .with_focused(|i| is_empty_live_session(i, has_live))
            .unwrap_or(false)
    });

    let jump_to_latest = when(
        move || position.get().is_some() && has_focus() && !is_empty.get(),
        move || {
            view()
                .absolute()
                .right(px(20.0))
                .bottom(px(12.0))
                .shadow(floating())
                .child(button_sized(
                    "Jump to latest ↓",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        position.set(None);
                        end.scroll_to_end(true);
                    },
                ))
        },
    );

    view()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(
            reading_scroll(end, position, store.reading.jump.get_untracked().is_some())
                .flex_1()
                .min_h(px(0.0))
                .child(reading(
                    column()
                        .gap(px(16.0))
                        .py(px(12.0))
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
                                            .child(transcript(store))
                                            .child(handoff_receipt(store))
                                    },
                                ))
                        })),
                )),
        )
        .child(jump_to_latest)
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
                                store.open_stage_tab(StageTab::Context);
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

fn lost_banner(store: Store) -> View {
    let lost = move || {
        store.with_focused(|i| match &i.link {
            Link::Lost(reason) => Some((i.key().to_string(), reason.clone())),
            _ => None,
        })?
    };
    view().child(when(
        move || lost().is_some(),
        move || {
            let remote = move || lost().and_then(|(key, _)| store.remote_attachment_for_boot(&key));
            card()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .p(px(12.0))
                .child(
                    body(move || match remote() {
                        Some(att) => match att.lease_id() {
                            Some(lease) => format!(
                                "Remote host `{}` offline · lease {lease}",
                                att.device_label
                            ),
                            None => format!("Remote host `{}` offline", att.device_label),
                        },
                        None => "Disconnected".to_string(),
                    })
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .tooltip(crate::desktop::hint(move || {
                        lost().map(|(_, r)| r).unwrap_or_default()
                    })),
                )
                .child(button(
                    move || {
                        if remote().is_some() {
                            "Reconnect"
                        } else {
                            "Reattach"
                        }
                    },
                    Tone::Plain,
                    move || {
                        if let Some(key) = store.focus.get_untracked() {
                            store.reattach(&key);
                        }
                    },
                ))
        },
    ))
}

fn notice_banner(store: Store) -> View {
    let notice = computed(move || {
        store
            .with_focused(|i| i.snap.notice.clone())
            .flatten()
            .filter(|n| {
                !crate::submissions::missed_steer(&n.message)
                    || store.missed_steer_preview().is_none()
            })
    });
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
                    .map(|w| (w.id.clone(), w.label(&i.snap), w.preview.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    column()
        .gap(px(12.0))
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
            move |m, _| {
                let (scope, _, message) = m.get();
                let assistant = message.role == Role::Assistant;
                let anchor = message.frame;
                let view = message_row(message, Some(store));
                if let Some(index) = anchor {
                    tape_view::linked_message(store, scope, index, assistant, view)
                } else {
                    view
                }
            },
        ))
        .child(when(
            move || store.focused_has_live(),
            move || message::reply(move || store.focused_live(), true),
        ))
        .child(kept_work::receipts(store))
        .child(actions(store))
        .child(message::turn_status_line(store))
        .child(each(
            move || pending_messages.get(),
            |(id, label, _): &(String, &'static str, String)| (id.clone(), *label),
            |item, _| {
                let (_, label, text) = item.get();
                message::pending_input(text, label)
            },
        ))
}

mod kept_work;

mod approvals;
pub(crate) use approvals::{approval_control, cycle_default_posture};
mod chips;
#[cfg(test)]
pub(crate) use chips::decode_file_url;
pub(crate) use chips::{
    ComposerChips, PromptHistory, ScopeChips, apply_draft_input, chips_strip, draft_scope_key,
    handle_dropped_files, live_scope_key, shell_mode_badge, style_composer_frame, target_scope_key,
};
mod message;
pub(crate) use message::{message_row, usage_readout};

pub(crate) mod composer;
mod handoff;
mod send;
mod shelf;
use composer::*;
use handoff::*;
pub(crate) use send::send_control;

#[cfg(test)]
mod tests;
