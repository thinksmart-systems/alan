//! Main pane: Root-First unified stage, quiet Project Bay trigger,
//! clean narrative with collapsed Action Summaries, Inline Process Receipts,
//! structured Handoff Receipt Cards with honest telemetry, and keyboard-first Composer.

use std::path::{Path, PathBuf};

use nsh_base::{MarkdownOptions, text_view};
use nsh_core::element::{ImageSrc, input};
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_agent::ActionOutcome;
use nsh_ui_nsh::{
    ButtonParts, ButtonPartsConfig, InputParts, InputPartsConfig, use_button_parts,
    use_input_parts, use_part,
};
use serde_json::Value;

use crate::agent_bridge::{ids, record_parts_handle};
use crate::avatar::{self, AvatarRole};
use crate::cli_bridge::WorkstreamDto;
use crate::components::{
    BtnSize, MONO, Tone, body, button, button_sized, button_sized_view, caption, card, column,
    floating, hairline, ink, kbd, mono, path, primary_fg, raised, row, section, small, status,
    sunken,
};
use crate::hardware::{self, TransportKind};
use crate::host_runner::Posture;
use crate::model::{
    ActionReceipt, Activity, BranchInfo, IsolationBacking, Message, MountChip, PlanStep,
    RequestKind, Role, TurnTelemetry, compact_cost, compact_ms, compact_tokens, content_hash,
    is_passing_branch_check, is_reject, option_label, plan_glyph,
};
use crate::state::{
    Attention, ConfirmedSubmitTarget, DrawerTab, Instance, Link, StageTab, Store, preview,
};
use crate::{tactile, tape_view};

const READING: f32 = 880.0;

fn submit_composer_or_slash(store: Store) {
    let draft = store.draft.get_untracked();
    if run_local_slash_command(store, &draft) {
        return;
    }
    store.submit(false);
}

/// Registers Composer, Mount Chip, and Stage Editor semantic controls.
pub(crate) fn register_canvas_controls(store: Store) {
    let draft = use_input_parts(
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
    record_parts_handle(draft.handle());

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
        let Some(Value::Object(obj)) = args.first() else {
            return Err(
            "confirmed submit requires `{ prompt, instance_key, agent, mounts? }` or `{ prompt, project_key, mounts? }`"
                .into(),
        );
        };
        let Some(prompt) = obj
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return Err("confirmed submit requires non-empty `prompt`".into());
        };
        let instance_key = non_empty_str_field(obj, "instance_key");
        let agent = non_empty_str_field(obj, "agent");
        let project_key = non_empty_str_field(obj, "project_key");
        let target = match (instance_key, agent, project_key) {
            (Some(k), Some(a), None) => ConfirmedSubmitTarget::Instance {
                instance_key: k.to_string(),
                agent: a.to_string(),
            },
            (None, None, Some(p)) => ConfirmedSubmitTarget::Project {
                project_key: p.to_string(),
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
                    let Some(mount_obj) = item.as_object() else {
                        return Err("confirmed submit `mounts` entries must be objects".into());
                    };
                    let Some(path) = non_empty_str_field(mount_obj, "path") else {
                        return Err("confirmed submit mount entry requires non-empty `path`".into());
                    };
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
        Ok((target, prompt.to_string(), mounts))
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
        let btn = use_button_parts(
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
        record_parts_handle(btn.handle());
    }

    let interrupt = use_button_parts(
        ButtonPartsConfig::with_args(ids::COMPOSER_INTERRUPT, "Interrupt Agent", move |_, _| {
            if untracked(|| store.focus.try_get()).flatten().is_none() {
                return ActionOutcome::Error("no active agent session".into());
            }
            store.interrupt();
            ActionOutcome::Ok
        })
        .section("Composer")
        .on_ui_press(move || {
            store.interrupt();
            Ok(())
        }),
    );
    record_parts_handle(interrupt.handle());

    let continue_q = use_button_parts(
        ButtonPartsConfig::with_args(
            ids::COMPOSER_CONTINUE_QUEUE,
            "Continue Queued Input",
            move |_, _| {
                if untracked(|| store.focus.try_get()).flatten().is_none() {
                    return ActionOutcome::Error("no active agent session".into());
                }
                store.continue_queue();
                ActionOutcome::Ok
            },
        )
        .section("Composer")
        .on_ui_press(move || {
            store.continue_queue();
            Ok(())
        }),
    );
    record_parts_handle(continue_q.handle());

    let chip_toggle = use_button_parts(
        ButtonPartsConfig::with_args(
            ids::MOUNT_CHIP_TOGGLE,
            "Toggle Mount Access",
            move |_, args| {
                let (path, rw) = match parse_mount_chip_toggle_args(args) {
                    Ok(parsed) => parsed,
                    Err(msg) => return ActionOutcome::Error(msg),
                };
                if !untracked(|| store.set_mount_chip_rw(&path, rw)) {
                    return ActionOutcome::Error(format!(
                        "mount chip `{}` is not attached",
                        path.display()
                    ));
                }
                ActionOutcome::Ok
            },
        )
        .section("Mounts")
        .confirm("Change host mount access mode (RO/RW)?")
        .on_ui_press(|| Ok(())),
    );
    record_parts_handle(chip_toggle.handle());

    let chip_remove = use_button_parts(
        ButtonPartsConfig::with_args(
            ids::MOUNT_CHIP_REMOVE,
            "Remove Mount Chip",
            move |_, args| {
                let path = match parse_explicit_path_arg(args, "path") {
                    Ok(p) => p,
                    Err(msg) => return ActionOutcome::Error(msg),
                };
                if !untracked(|| store.remove_mount_chip_exact(&path)) {
                    return ActionOutcome::Error(format!(
                        "mount chip `{}` is not attached",
                        path.display()
                    ));
                }
                ActionOutcome::Ok
            },
        )
        .section("Mounts")
        .confirm("Remove host mount chip from composer?")
        .on_ui_press(|| Ok(())),
    );
    record_parts_handle(chip_remove.handle());

    let open_editor = use_button_parts(
        ButtonPartsConfig::new(ids::STAGE_OPEN_EDITOR, "Open in Editor", move || {
            store.open_in_editor();
            Ok(())
        })
        .section("Stage"),
    );
    record_parts_handle(open_editor.handle());
}

pub fn render(store: Store) -> View {
    let has_focus = move || store.focused().is_some();
    let has_project = move || store.focused_project().is_some();
    let has_target = move || has_focus() || has_project();
    let show_dock = move || has_target() && store.stage_tab.get() == StageTab::Conversation;

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(when(move || !has_target(), move || empty_state(store)))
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

/// Centered fluid reading column helper (`max_w 880px`).
pub fn reading(child: impl IntoElement) -> View {
    view()
        .flex()
        .flex_row()
        .justify_center()
        .px(px(20.0))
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
                .p(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::card())
                .shadow(raised())
                .child(
                    view()
                        .p(px(2.0))
                        .rounded(px(3.0))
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
                            .rounded(px(2.0))
                            .overflow_hidden()
                            .object_fit(ResizeMode::Cover),
                        ),
                ),
        )
        .child(
            text("What are we working on?")
                .text_size(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(-0.4))
                .text_color(ink::text()),
        )
        .child(
            body("Open any local project folder to work with Alan, or start a quick chat.")
                .text_color(ink::muted())
                .max_w(px(440.0)),
        )
        .child(
            row()
                .gap(px(10.0))
                .child(button_sized(
                    "Open Project Folder…",
                    Tone::Primary,
                    BtnSize::Md,
                    move || store.pick_project(),
                ))
                .child(button_sized(
                    "Quick Chat",
                    Tone::Plain,
                    BtnSize::Md,
                    move || store.open_scratchpad(),
                ))
                .child(button_sized(
                    "Scan Terminals",
                    Tone::Quiet,
                    BtnSize::Md,
                    move || store.scan(),
                )),
        )
        .child(when(
            move || !store.candidates.with(Vec::is_empty),
            move || {
                card()
                    .w_full()
                    .max_w(px(460.0))
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(section("Running terminal sessions"))
                    .child(each(
                        move || store.candidates.get(),
                        |c| c.status.boot_id.clone(),
                        move |item, _| {
                            let cand = item.get();
                            let attach_cand = cand.clone();
                            row()
                                .gap(px(8.0))
                                .items_center()
                                .child(mono(format!("alan · {}", cand.short_id())))
                                .child(caption(format!("pid {}", cand.status.pid)))
                                .child(view().flex_1())
                                .child(button_sized(
                                    "Attach",
                                    Tone::Plain,
                                    BtnSize::Xs,
                                    move || store.attach(attach_cand.clone()),
                                ))
                        },
                    ))
            },
        ))
}

fn is_empty_live_session(i: &Instance) -> bool {
    i.link == Link::Live
        && i.snap.activity != Activity::Running
        && i.snap.messages.is_empty()
        && i.live.is_empty()
        && i.snap.actions.is_empty()
        && i.snap.branches.is_empty()
        && i.snap.requests.is_empty()
}

fn empty_live_session(store: Store) -> View {
    let seed = store
        .focused()
        .map(|i| format!("root:{}", i.label()))
        .unwrap_or_else(|| "root:quick".to_string());

    column()
        .items_center()
        .gap(px(8.0))
        .pt(px(40.0))
        .pb(px(16.0))
        .child(avatar::agent_avatar(
            seed,
            AvatarRole::Root,
            move || "idle".into(),
            32.0,
        ))
        .child(
            text(move || {
                store
                    .focused()
                    .map(|i| {
                        if i.is_scratchpad() {
                            "Quick Chat".to_string()
                        } else {
                            i.label()
                        }
                    })
                    .unwrap_or_default()
            })
            .text_size(px(20.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink::text()),
        )
        .child(
            small(move || {
                if store.focused().is_some_and(|i| i.is_scratchpad()) {
                    "Ask Alan anything. Ephemeral quick chats stay outside your project list."
                } else {
                    "Session is ready. Send a message below to get started."
                }
            })
            .text_color(ink::muted()),
        )
}

fn stage_conversation(store: Store) -> View {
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

    let has_focus = move || store.focused().is_some();
    let has_project = move || store.focused_project().is_some();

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
                    .gap(px(14.0))
                    .py(px(18.0))
                    .child(when(has_focus, move || stage_header(store)))
                    .child(when(
                        move || !has_focus() && has_project(),
                        move || project_launchpad(store),
                    ))
                    .child(when(has_focus, move || {
                        column()
                            .gap(px(14.0))
                            .child(lost_banner(store))
                            .child(notice_banner(store))
                            .child(when(
                                move || store.focused().is_some_and(|i| is_empty_live_session(&i)),
                                move || empty_live_session(store),
                            ))
                            .child(plan(store))
                            .child(process_receipts(store))
                            .child(transcript(store))
                            .child(handoff_receipt(store))
                    })),
            )),
    )
}

fn normalize_isolation_badge(raw: &str) -> String {
    match IsolationBacking::parse(raw) {
        Some(IsolationBacking::Cow) => "CoW".into(),
        Some(IsolationBacking::GitWorktree) => "CoW · git-worktree".into(),
        Some(IsolationBacking::Shared) => "Shared".into(),
        Some(IsolationBacking::ReadOnly) => "RO".into(),
        None => raw.trim().to_string(),
    }
}

fn stage_header(store: Store) -> View {
    let breadcrumb_row = view().child(each(
        move || {
            if let Some(i) = store.focused() {
                let project_label = store
                    .focused_project()
                    .map(|p| p.display_name())
                    .unwrap_or_else(|| i.label());
                vec![(
                    i.key().to_string(),
                    project_label,
                    i.agent_path(),
                    i.snap.root_agent.clone(),
                    i.is_tty(),
                    false,
                )]
            } else if let Some(p) = store.focused_project() {
                vec![(
                    p.project_key.clone(),
                    p.display_name(),
                    "/agent/root".to_string(),
                    "/agent/root".to_string(),
                    false,
                    true,
                )]
            } else {
                Vec::new()
            }
        },
        Clone::clone,
        move |item, _| {
            let (key_or_pk, project_label, agent_path, root_agent, is_tty, is_idle_project) =
                item.get();
            let in_child = !is_idle_project && !root_agent.is_empty() && agent_path != root_agent;
            let role = if in_child {
                AvatarRole::Worker
            } else {
                AvatarRole::Root
            };
            let seed = if in_child {
                agent_path.clone()
            } else {
                format!("root:{project_label}")
            };
            let pid_label = agent_path.rsplit('/').next().unwrap_or("agent").to_string();
            let child_isolation = if in_child {
                store.focused().and_then(|i| {
                    let proc_iso = i
                        .snap
                        .processes
                        .iter()
                        .find(|p| p.agent_path == agent_path)
                        .map(|p| p.isolation.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(normalize_isolation_badge);
                    proc_iso.or_else(|| i.snap.telemetry.isolation.map(|b| b.label().to_string()))
                })
            } else {
                None
            };
            let return_key = key_or_pk.clone();
            let return_root = root_agent.clone();
            let return_key_btn = key_or_pk.clone();
            let return_root_btn = root_agent.clone();

            let mut crumb = row()
                .gap(px(6.0))
                .child(avatar::agent_avatar(
                    seed,
                    role,
                    move || {
                        if let Some(i) = store.focused() {
                            i.state_text()
                        } else if store.is_starting_selected_project() {
                            "attaching".into()
                        } else {
                            "idle".into()
                        }
                    },
                    24.0,
                ))
                .child(
                    text(project_label)
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::text()),
                );

            if in_child {
                crumb = crumb
                    .child(caption("/"))
                    .child(button_sized("Main", Tone::Quiet, BtnSize::Xs, move || {
                        store.focus_agent(&return_key, return_root.clone());
                    }))
                    .child(caption("▸"))
                    .child(mono(match &child_isolation {
                        Some(iso) if !iso.is_empty() => format!("#{pid_label} · {iso}"),
                        _ => format!("#{pid_label}"),
                    }))
                    .child(button_sized(
                        "← Back",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            store.focus_agent(&return_key_btn, return_root_btn.clone());
                        },
                    ));
            }

            if is_tty {
                crumb = crumb.child(tag_pill("tty", ink::muted(), ink::well()));
            }

            crumb
                .child(view().flex_1())
                .child(when(
                    move || {
                        store
                            .focused_project()
                            .is_some_and(|p| p.streams.iter().any(|s| s.state != "archived"))
                    },
                    move || {
                        button_sized(
                            move || {
                                let n = store
                                    .focused_project()
                                    .map(|p| {
                                        p.streams.iter().filter(|s| s.state != "archived").count()
                                    })
                                    .unwrap_or(0);
                                format!("{n} workstreams")
                            },
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || store.toggle_rack_bay(),
                        )
                        .rounded(px(11.0))
                        .border_color(ink::line())
                    },
                ))
                .child(status(move || {
                    if let Some(i) = store.focused() {
                        i.state_text()
                    } else if store.is_starting_selected_project() {
                        "starting…".into()
                    } else {
                        "idle".into()
                    }
                }))
        },
    ));

    column()
        .gap(px(10.0))
        .child(breadcrumb_row)
        .child(hairline())
}

fn tag_pill(label: impl IntoReactive<SharedString>, fg: Hsla, bg: Hsla) -> View {
    view()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .border_1()
        .border_color(ink::line())
        .bg(bg)
        .child(
            text(label)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(10.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

#[cfg(test)]
fn workstream_mode_badge(ws: &WorkstreamDto, branches: &[BranchInfo]) -> (&'static str, bool) {
    match ws.write_mode.as_str() {
        "worktree" => {
            let branch_fallback = branches.iter().any(|b| {
                (b.name == ws.name
                    || (ws.worktree_ref.is_some() && b.workspace_ref == ws.worktree_ref))
                    && b.backing_kind == Some(IsolationBacking::GitWorktree)
            });
            let ref_fallback = ws.worktree_ref.as_deref().is_some_and(|r| {
                let lower = r.to_ascii_lowercase();
                lower.contains("git-worktree") || lower.contains("git_worktree")
            });
            ("CoW", branch_fallback || ref_fallback)
        }
        "shared_queue" => ("Shared", false),
        _ => ("RO", false),
    }
}

fn starter_card(
    store: Store,
    title: &'static str,
    summary: &'static str,
    prompt: &'static str,
) -> View {
    card()
        .flex_1()
        .min_w(px(0.0))
        .p(px(12.0))
        .gap(px(5.0))
        .cursor_pointer()
        .hover(|s| s.border_color(ink::line_strong()).bg(ink::well()))
        .active(|s| s.scale(0.99))
        .on_press(move || {
            store.draft.set(prompt.to_string());
            store.submit(false);
        })
        .child(
            body(title)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink::text()),
        )
        .child(small(summary).text_color(ink::muted()))
}

fn project_launchpad(store: Store) -> View {
    let starting_banner = when(
        move || store.is_starting_selected_project(),
        move || {
            card()
                .p(px(12.0))
                .border_color(ink::accent_border())
                .bg(ink::warn_wash())
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            view()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(ink::wait()),
                        )
                        .child(
                            body("Starting Alan session for this project…")
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(view().flex_1())
                        .child(caption("Your prompt will deliver automatically")),
                )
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
        .items_center()
        .gap(px(8.0))
        .pt(px(28.0))
        .child(avatar::agent_avatar(
            store
                .focused_project()
                .map(|p| format!("root:{}", p.display_name()))
                .unwrap_or_else(|| "root:project".to_string()),
            AvatarRole::Root,
            move || {
                if store.is_starting_selected_project() {
                    "attaching".into()
                } else {
                    "idle".into()
                }
            },
            36.0,
        ))
        .child(
            text(move || {
                store
                    .focused_project()
                    .map(|p| p.display_name())
                    .unwrap_or_default()
            })
            .text_size(px(22.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink::text()),
        )
        .child(path(move || {
            store
                .focused_project()
                .map(|p| p.canonical_root_path.display().to_string())
                .unwrap_or_default()
        }));

    let missing_card = card()
        .p(px(16.0))
        .gap(px(10.0))
        .border_color(ink::danger())
        .child(body("This folder no longer exists on disk.").font_weight(FontWeight::SEMIBOLD))
        .child(small(
            "Remove it from your project list, or open another local folder to start working.",
        ))
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized(
                    "Remove Project",
                    Tone::Danger,
                    BtnSize::Sm,
                    move || {
                        if let Some(p) = store.focused_project() {
                            let name = p.display_name();
                            store.unbind_project(p.project_key, name);
                        }
                    },
                ))
                .child(button_sized(
                    "Open Another Folder…",
                    Tone::Plain,
                    BtnSize::Sm,
                    move || store.pick_project(),
                )),
        );

    let ready_body = column()
        .gap(px(16.0))
        .items_center()
        .child(
            small("Describe what you want Alan to do in this project, or pick a starting point.")
                .text_color(ink::muted()),
        )
        .child(
            row()
                .w_full()
                .gap(px(10.0))
                .child(starter_card(
                    store,
                    "Understand codebase",
                    "Summarize architecture, key modules, and test setup",
                    "Explore this repository and summarize its architecture, key modules, and how to run tests.",
                ))
                .child(starter_card(
                    store,
                    "Review git changes",
                    "Inspect working tree status and recent commits",
                    "Check git status and recent changes, and summarize what is currently in progress.",
                ))
                .child(starter_card(
                    store,
                    "Plan next task",
                    "Scope out a new feature, refactor, or bug fix",
                    "Help me plan my next feature or fix in this project. Ask me what I want to build first.",
                )),
        )
        .child(when(
            move || active_ws_count() > 0 || unread_count() > 0,
            move || {
                card()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .bg(ink::well())
                    .child(
                        row()
                            .gap(px(8.0))
                            .items_center()
                            .child(small(move || {
                                let ws = active_ws_count();
                                let unread = unread_count();
                                match (ws, unread) {
                                    (w, u) if w > 0 && u > 0 => {
                                        format!("{w} workstreams · {u} unread updates")
                                    }
                                    (w, 0) => format!("{w} workstreams available"),
                                    (_, u) => format!("{u} unread inbox updates"),
                                }
                            }))
                            .child(view().flex_1())
                            .child(when(
                                move || active_ws_count() > 0,
                                move || {
                                    button_sized("Open Bay", Tone::Quiet, BtnSize::Xs, move || {
                                        store.open_rack_bay();
                                    })
                                },
                            ))
                            .child(when(
                                move || unread_count() > 0,
                                move || {
                                    button_sized("View Inbox", Tone::Plain, BtnSize::Xs, move || {
                                        store.open_drawer(DrawerTab::Mnt);
                                    })
                                },
                            )),
                    )
            },
        ));

    column()
        .gap(px(18.0))
        .child(starting_banner)
        .child(header)
        .child(when(is_missing, move || missing_card.clone()))
        .child(when(move || !is_missing(), move || ready_body.clone()))
}

/// Inline Live Process Receipt Cards when child Agent Processes exist.
fn process_receipts(store: Store) -> View {
    let children = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                let active_agent = i.agent_path();
                i.snap
                    .processes
                    .into_iter()
                    .filter(|p| p.agent_path != i.snap.root_agent)
                    .map(|p| (fk.clone(), active_agent.clone(), p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    view().child(when(
        move || !children().is_empty(),
        move || {
            column()
                .gap(px(8.0))
                .child(
                    row()
                        .child(section("Active Process Receipts"))
                        .child(view().flex_1())
                        .child(caption("Click a card to dive into /agent/<pid>")),
                )
                .child(each(
                    children,
                    |(fk, cur, p)| {
                        (
                            fk.clone(),
                            cur.clone(),
                            p.agent_path.clone(),
                            p.status.clone(),
                        )
                    },
                    move |proc_item, _| {
                        let (fk, cur, p) = proc_item.get();
                        let target = p.agent_path.clone();
                        let seed = p.agent_path.clone();
                        let p_status = p.status.clone();
                        let p_status_badge = p.status.clone();
                        let iso = normalize_isolation_badge(&p.isolation);
                        let active = cur == p.agent_path;

                        card()
                            .p(px(10.0))
                            .border_color(if active {
                                ink::accent_border()
                            } else {
                                ink::line()
                            })
                            .bg(if active {
                                ink::klein_wash()
                            } else {
                                ink::card()
                            })
                            .cursor_pointer()
                            .hover(|s| s.border_color(ink::line_strong()))
                            .on_press(move || {
                                tactile::play(tactile::Click::Toggle);
                                store.focus_agent(&fk, target.clone());
                            })
                            .child(
                                row()
                                    .gap(px(10.0))
                                    .child(avatar::agent_avatar(
                                        seed,
                                        AvatarRole::Worker,
                                        move || p_status.clone(),
                                        22.0,
                                    ))
                                    .child(mono(format!("#{}", p.pid)))
                                    .child(body(p.title).font_weight(FontWeight::MEDIUM))
                                    .child(tag_pill(
                                        iso.clone(),
                                        if iso == "CoW" {
                                            ink::klein()
                                        } else {
                                            ink::muted()
                                        },
                                        if iso == "CoW" {
                                            ink::klein_wash()
                                        } else {
                                            ink::well()
                                        },
                                    ))
                                    .child(status(move || p_status_badge.clone()))
                                    .child(view().flex_1())
                                    .child(caption(if active { "focused" } else { "Dive in ▸" })),
                            )
                    },
                ))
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
                        ink::danger_wash()
                    } else {
                        ink::warn_wash()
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
                let scope = format!("{}|{}", i.key(), i.snap.agent);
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
            move || messages().is_empty() && store.focused().is_some_and(|i| i.live.is_empty()),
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

fn is_read_only_action(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "read"
            | "read_file"
            | "cat"
            | "ls"
            | "list"
            | "list_dir"
            | "glob"
            | "grep"
            | "find"
            | "search"
            | "stat"
            | "inspect"
            | "view"
            | "git_status"
            | "git_diff"
            | "git_log"
    )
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
        if ro
            && let Some(last) = groups.last_mut()
            && last.read_only
        {
            last.items.push(action);
            continue;
        }
        if !ro
            && let Some(last) = groups.last_mut()
            && !last.read_only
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
    let groups = move || {
        store
            .focused()
            .map(|i| {
                let scope = format!("{}|{}", i.key(), i.agent_path());
                let n = i.snap.actions.len();
                let raw = i.snap.actions[n.saturating_sub(16)..].to_vec();
                group_actions(raw)
                    .into_iter()
                    .map(|g| (scope.clone(), g))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    view().child(when(
        move || !groups().is_empty(),
        move || {
            column()
                .gap(px(6.0))
                .child(each(groups, action_group_key, move |item, _| {
                    let (scope, g) = item.get();
                    let gid = format!("{scope}|{}", g.id);
                    let toggle_gid = gid.clone();
                    let is_ro = g.read_only;
                    let running = g.items.iter().filter(|a| a.running()).count();
                    let label = if is_ro {
                        format!(
                            "Action Summary · {} read-only {}",
                            g.items.len(),
                            if g.items.len() == 1 { "step" } else { "steps" }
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
                                    tactile::play(tactile::Click::Toggle);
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
                                let glyph = if a.running() { "●" } else { "✓" };
                                inner = inner.child(
                                    row()
                                        .gap(px(8.0))
                                        .child(mono(format!("{glyph} {}", a.title)))
                                        .child(view().flex_1())
                                        .child(caption(a.status.clone())),
                                );
                            }
                            let box_view = card()
                                .p(px(10.0))
                                .child(tactile::stagger_content(inner, 60.0, 120.0));
                            tactile::reveal(box_view, 0.0, -6.0, None, tactile::EXPAND_MS, true)
                        }))
                }))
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
    let lower = cmd.to_ascii_lowercase();
    lower.contains("test")
        || lower.contains("clippy")
        || lower.contains("check")
        || lower.contains("fmt")
        || lower.contains("lint")
        || lower.contains("pytest")
        || lower.contains("vitest")
        || lower.contains("jest")
}

fn normalize_check_command(cmd: &str) -> String {
    cmd.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_proof_chips(branches: &[BranchInfo], actions: &[ActionReceipt]) -> Vec<String> {
    let mut proofs = Vec::new();
    for b in branches {
        if let Some(checks) = &b.checks_summary {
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
    }

    // Track current-turn check outcomes chronologically so a newer non-ok result
    // invalidates any earlier ok result for the same check command.
    let mut latest_checks: Vec<(String, String)> = Vec::new();
    for a in actions.iter().filter(|a| a.in_current_turn) {
        let Some(cmd) = &a.command else {
            continue;
        };
        if !is_check_or_test_command(cmd) {
            continue;
        }
        let key = normalize_check_command(cmd);
        latest_checks.retain(|(existing, _)| existing != &key);
        let ok = matches!(a.status.as_str(), "ok" | "completed" | "succeeded" | "done");
        if ok {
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
    let mut cells = Vec::new();
    if let Some(ms) = t.elapsed_ms {
        cells.push(("elapsed", compact_ms(ms)));
    }
    if let Some(in_tok) = t.input_tokens {
        cells.push(("in", compact_tokens(in_tok)));
    }
    if let Some(out_tok) = t.output_tokens {
        cells.push(("out", compact_tokens(out_tok)));
    }
    if let Some(cache_tok) = t.cache_tokens {
        cells.push(("cache", compact_tokens(cache_tok)));
    }
    if let Some(cost) = t.cost_usd {
        cells.push(("cost", compact_cost(cost)));
    }
    if let Some(turns) = t.turns {
        cells.push(("turns", turns.to_string()));
    }
    if let Some(tools) = t.tool_count {
        cells.push(("tools", tools.to_string()));
    }
    if let Some(iso) = t.isolation {
        cells.push(("isolation", iso.label().to_string()));
    }
    cells
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct HandoffReceiptData {
    source_key: String,
    agent_path: String,
    verdict: String,
    activity: Activity,
    proofs: Vec<String>,
    branch: Option<BranchInfo>,
    cells: Vec<(&'static str, String)>,
    commands: Vec<String>,
    can_rollback: bool,
}

fn build_handoff_receipt(i: &Instance) -> Option<HandoffReceiptData> {
    if i.snap.activity == Activity::Running || !i.live.is_empty() || !has_completed_work(i) {
        return None;
    }
    let primary_branch = i
        .snap
        .branches
        .iter()
        .find(|b| b.status == "selected")
        .or_else(|| i.snap.branches.first())
        .cloned();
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
        .unwrap_or_else(|| "Turn completed".into());
    let proofs = collect_proof_chips(&i.snap.branches, &i.snap.actions);
    let cells = telemetry_cells(&i.snap.telemetry);
    let commands = i.snap.telemetry.executed_commands.clone();
    let can_rollback = i
        .snap
        .tape_frames
        .iter()
        .any(|f| f.kind == crate::model::TapeKind::Input);
    Some(HandoffReceiptData {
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
            store
                .focused()
                .as_ref()
                .and_then(build_handoff_receipt)
                .into_iter()
                .collect::<Vec<_>>()
        },
        handoff_receipt_key,
        move |item, _| {
            let HandoffReceiptData {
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
            let confirm_rollback = signal(false);

            let status_led_color = match activity {
                Activity::Paused => ink::wait(),
                _ => ink::run(),
            };
            let status_label = match activity {
                Activity::Paused => "Paused",
                _ => "Handoff",
            };

            let mut receipt = card()
                .p(px(14.0))
                .gap(px(10.0))
                .border_color(ink::line_strong())
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            view()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(status_led_color),
                        )
                        .child(section(status_label))
                        .child(body(verdict).font_weight(FontWeight::MEDIUM).flex_1()),
                );

            if !proofs.is_empty() {
                let mut proof_row = row().gap(px(6.0));
                for p in proofs {
                    proof_row = proof_row.child(
                        view()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(ink::run_border())
                            .bg(ink::run_wash())
                            .child(
                                text(format!("✓ {p}"))
                                    .font_family(MONO)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ink::run()),
                            ),
                    );
                }
                receipt = receipt.child(proof_row);
            }

            // Topology-agnostic Delivery Anchor
            let anchor = match &branch {
                Some(b) => {
                    let mut anchor_row =
                        row()
                            .gap(px(8.0))
                            .child(caption("Delivery"))
                            .child(tag_pill(
                                format!("branch: {}", b.name),
                                ink::text(),
                                ink::well(),
                            ));
                    if let Some(base) = &b.base {
                        anchor_row = anchor_row.child(caption(format!("base: {base}")));
                    }
                    if let Some(ws_ref) = &b.workspace_ref {
                        anchor_row = anchor_row.child(path(ws_ref.clone()));
                    }
                    if let Some(diff_sum) = &b.diff_summary {
                        anchor_row =
                            anchor_row.child(mono(diff_sum.clone()).text_color(ink::muted()));
                    }
                    if let Some(bk) = b.backing_kind {
                        let (label, is_fb) = crate::changes_view::backing_display(Some(bk));
                        anchor_row = anchor_row.child(tag_pill(
                            label,
                            if is_fb { ink::wait() } else { ink::klein() },
                            if is_fb {
                                ink::warn_wash()
                            } else {
                                ink::klein_wash()
                            },
                        ));
                    }
                    anchor_row
                }
                None => row()
                    .gap(px(8.0))
                    .child(caption("Delivery"))
                    .child(small("Direct workspace · changes apply in-place")),
            };
            receipt = receipt.child(anchor);

            // Tabular Machine Telemetry Footer Strip
            if !cells.is_empty() || !commands.is_empty() {
                let mut strip = row()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::well())
                    .gap(px(14.0));
                for (k, v) in cells {
                    strip = strip.child(
                        row()
                            .gap(px(4.0))
                            .child(caption(k))
                            .child(mono(v).font_weight(FontWeight::MEDIUM)),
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
                receipt = receipt.child(strip);
            }

            if !commands.is_empty() {
                let cmd_list = commands.clone();
                receipt = receipt.child(when(
                    move || commands_open.get(),
                    move || {
                        let mut box_col = column()
                            .p(px(10.0))
                            .gap(px(4.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(ink::line())
                            .bg(ink::well())
                            .shadow(sunken());
                        for cmd in &cmd_list {
                            box_col = box_col.child(mono(format!("$ {cmd}")));
                        }
                        box_col
                    },
                ));
            }

            // Quiet Secondary Actions: Diff | Rewind context | Open ↗
            let mut actions_row = row().gap(px(6.0)).child(button_sized(
                "Diff",
                Tone::Quiet,
                BtnSize::Xs,
                move || {
                    store.stage_tab.set(StageTab::Changes);
                },
            ));
            if can_rollback {
                actions_row = actions_row
                    .child(when(
                        move || !confirm_rollback.get(),
                        move || {
                            button_sized("Rewind context", Tone::Quiet, BtnSize::Xs, move || {
                                confirm_rollback.set(true);
                            })
                        },
                    ))
                    .child(when(
                        move || confirm_rollback.get(),
                        move || {
                            row()
                                .gap(px(4.0))
                                .child(button_sized(
                                    "Rewind -1 turn (context only)",
                                    Tone::Danger,
                                    BtnSize::Xs,
                                    move || {
                                        confirm_rollback.set(false);
                                        store.rollback_to_turns(1);
                                    },
                                ))
                                .child(button_sized(
                                    "Cancel",
                                    Tone::Quiet,
                                    BtnSize::Xs,
                                    move || {
                                        confirm_rollback.set(false);
                                    },
                                ))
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
            actions_row = actions_row.child(open_editor_btn).child(view().flex_1());

            receipt.child(hairline()).child(actions_row)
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
            .on_file_drop(move |ev: &FileDropEvent| {
                handle_dropped_files(store, &ev.uris);
            })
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
        let answer_parts = use_part::<InputParts>(ids::YIELD_ANSWER_DRAFT);
        let answer_input = {
            let inp = input()
                .placeholder("Or type an answer")
                .value(move || store.answer_draft.get())
                .on_submit(move |v: &str| store.respond(&submit, v));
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
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(ink::line_strong())
                    .bg(ink::card())
                    .shadow(sunken())
                    .child(answer_input),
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
    ink::accent_border()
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
    let mut added = 0usize;
    for uri in uris {
        if let Some(path) = decode_file_url(uri) {
            store.add_mount_chip(path, false);
            added += 1;
        }
    }
    if added > 0 {
        tactile::play(tactile::Click::Confirm);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlashCommandHint {
    command: &'static str,
    description: &'static str,
    hint: &'static str,
}

const SLASH_COMMANDS: &[SlashCommandHint] = &[
    SlashCommandHint {
        command: "/mount",
        description: "Attach host directory as RO mount chip",
        hint: "⌘⇧M",
    },
    SlashCommandHint {
        command: "/tape",
        description: "Switch to Execution Tape & checkpoints",
        hint: "⌘T",
    },
    SlashCommandHint {
        command: "/diff",
        description: "Switch to full-width Changes diff",
        hint: "⌘D",
    },
    SlashCommandHint {
        command: "/attach",
        description: "Copy alan attach command for terminal",
        hint: "⌘⇧C",
    },
    SlashCommandHint {
        command: "/stop",
        description: "Stop the active run",
        hint: "Esc",
    },
];

fn matching_slash_commands(draft: &str) -> Vec<&'static SlashCommandHint> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|c| c.command.starts_with(&lower))
        .collect()
}

fn run_local_slash_command(store: Store, raw_cmd: &str) -> bool {
    match raw_cmd.trim().to_ascii_lowercase().as_str() {
        "/mount" => {
            store.draft.set(String::new());
            store.open_mount_picker();
            true
        }
        "/tape" => {
            store.draft.set(String::new());
            store.stage_tab.set(StageTab::Tape);
            true
        }
        "/diff" => {
            store.draft.set(String::new());
            store.stage_tab.set(StageTab::Changes);
            true
        }
        "/attach" => {
            store.draft.set(String::new());
            store.copy_attach();
            true
        }
        "/stop" => {
            store.draft.set(String::new());
            store.interrupt();
            true
        }
        _ => false,
    }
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
        || store.mount_picker_open.get_untracked()
        || store.open_prompt.get_untracked().is_some()
        || store.palette_open.get_untracked()
        || store.settings_open.get_untracked()
        || store.yield_inspect_open.get_untracked()
        || store.stage_tab.get_untracked() != StageTab::Conversation
}

fn active_posture_label(raw: &str, is_tty: bool) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "governed" | "confined" => "Governed".into(),
        "smart" | "confined-smart" => "Smart".into(),
        "trusted" | "unconfined" => "Trusted".into(),
        "" => {
            if is_tty {
                "Terminal".into()
            } else {
                "Active".into()
            }
        }
        other => other.to_string(),
    }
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
            .focused()
            .map(|i| i.key().to_string())
            .or_else(|| store.focused_project().map(|p| p.project_key));
        let changed = last_target_key.with_untracked(|prev| *prev != cur_key);
        if changed {
            last_target_key.set(cur_key);
            if !modal_or_substage_active(store) {
                input_ref.focus();
            }
        }
    });

    let running = move || {
        store
            .focused()
            .is_some_and(|i| i.snap.activity == Activity::Running)
    };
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
                .focused()
                .is_some_and(|i| i.snap.activity == Activity::Running);
            store.submit(is_running);
        },
    );

    on_key_with(
        "tab",
        KeyOptions {
            when: When::Always,
            pass_through: true,
            ..Default::default()
        },
        move |_| {
            if modal_or_substage_active(store) {
                return;
            }
            let target = active_chip_path
                .get_untracked()
                .filter(|p| {
                    store
                        .mount_chips
                        .with_untracked(|chips| chips.iter().any(|c| c.path == *p))
                })
                .or_else(|| {
                    store
                        .mount_chips
                        .with_untracked(|chips| chips.last().map(|c| c.path.clone()))
                });
            if let Some(path) = target {
                store.toggle_mount_chip_rw(&path);
                tactile::play(tactile::Click::Toggle);
            }
        },
    );

    // Escape cascade is unified globally through `AgentLayerStack` (`crate::handle_escape`).

    let mount_bar = row()
        .gap(px(6.0))
        .child(each(
            move || store.mount_chips.get(),
            |c: &MountChip| (c.path.clone(), c.read_write),
            move |item, _| {
                let chip = item.get();
                let toggle_path = chip.path.clone();
                let remove_path = chip.path.clone();
                let mode_color = if chip.read_write {
                    ink::wait()
                } else {
                    ink::klein()
                };
                let mode_bg = if chip.read_write {
                    ink::warn_wash()
                } else {
                    ink::klein_wash()
                };
                row()
                    .gap(px(5.0))
                    .pl(px(7.0))
                    .pr(px(4.0))
                    .py(px(2.5))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::well())
                    .child(
                        row()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_press(move || {
                                active_chip_path.set(Some(toggle_path.clone()));
                                store.toggle_mount_chip_rw(&toggle_path);
                                tactile::play(tactile::Click::Toggle);
                            })
                            .child(mono(chip.display_name()))
                            .child(
                                view()
                                    .px(px(4.5))
                                    .py(px(0.5))
                                    .rounded(px(3.0))
                                    .bg(mode_bg)
                                    .child(
                                        text(chip.mode_label())
                                            .font_family(MONO)
                                            .text_size(px(9.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(mode_color),
                                    ),
                            ),
                    )
                    .child(
                        view()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .on_press(move || {
                                store.remove_mount_chip(&remove_path);
                            })
                            .child(caption("×")),
                    )
            },
        ))
        .child(button_sized(
            "+ Mount (⌘⇧M)",
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                store.open_mount_picker();
            },
        ))
        .child(view().flex_1())
        .child(when(
            move || !store.mount_chips.with(Vec::is_empty),
            || caption("click or Tab toggles RO/RW · drop folder"),
        ));

    let slash_hints = move || matching_slash_commands(&store.draft.get());
    let slash_popover = when(
        move || !slash_hints().is_empty(),
        move || {
            card().p(px(6.0)).gap(px(2.0)).child(each(
                slash_hints,
                |h: &&SlashCommandHint| h.command,
                move |item, _| {
                    let h = item.get();
                    let cmd = h.command;
                    row()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .on_press(move || {
                            run_local_slash_command(store, cmd);
                        })
                        .child(mono(h.command).text_color(ink::klein()))
                        .child(small(h.description))
                        .child(view().flex_1())
                        .child(kbd(h.hint))
                },
            ))
        },
    );

    let at_mentions = move || {
        let draft = store.draft.get();
        let Some(query) = active_at_mention(&draft) else {
            return Vec::new();
        };
        let root = store
            .focused()
            .and_then(|i| i.project_dir)
            .or_else(|| store.focused_project().map(|p| p.canonical_root_path));
        let streams = store
            .focused_project()
            .map(|p| p.streams)
            .unwrap_or_default();
        let chips = store.mount_chips.get();
        project_mention_candidates(root.as_deref(), &streams, &chips, query)
    };
    let mention_popover = when(
        move || !at_mentions().is_empty(),
        move || {
            card().p(px(6.0)).gap(px(2.0)).child(each(
                at_mentions,
                |(rel, kind): &(String, &'static str)| (rel.clone(), *kind),
                move |item, _| {
                    let (rel, kind) = item.get();
                    let insert_rel = rel.clone();
                    row()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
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
        },
    );

    let submit_action = move || submit_composer_or_slash(store);
    let draft_input = {
        let inp = input()
            .auto_focus(true)
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .placeholder("Ask Alan about this project… (! command, @ file, / slash)")
            .caret_color(ink::klein())
            .value(move || store.draft.get())
            .on_submit(move |_: &str| submit_action());
        if let Some(p) = &draft_parts {
            p.bind_text_input(inp)
        } else {
            inp.element_ref(&input_ref)
                .on_change(move |v: &str| store.draft.set(v.to_string()))
        }
    };

    column()
        .gap(px(6.0))
        .child(slash_popover)
        .child(mention_popover)
        .child(
            view()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::card())
                .shadow(floating())
                .on_file_drop(move |ev: &FileDropEvent| {
                    handle_dropped_files(store, &ev.uris);
                })
                .child(mount_bar)
                .child(hairline())
                .child(
                    row()
                        .gap(px(8.0))
                        .items_center()
                        .child(when(is_cmd, || {
                            view()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(ink::accent_border())
                                .bg(ink::klein_wash())
                                .child(
                                    text("CMD")
                                        .font_family(MONO)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ink::klein()),
                                )
                        }))
                        .child(view().flex_1().min_w(px(0.0)).child(draft_input)),
                )
                .child(hairline())
                .child(
                    row()
                        .gap(px(6.0))
                        .items_center()
                        .child(when(
                            move || store.focused().is_some(),
                            move || {
                                tag_pill(
                                    move || {
                                        let Some(i) = store.focused() else {
                                            return String::new();
                                        };
                                        format!(
                                            "Mode: {}",
                                            active_posture_label(&i.posture, i.is_tty())
                                        )
                                    },
                                    ink::muted(),
                                    ink::well(),
                                )
                            },
                        ))
                        .child(when(
                            move || store.focused().is_none(),
                            move || {
                                button_sized(
                                    move || {
                                        format!("Mode: {}", store.default_posture.get().label())
                                    },
                                    Tone::Quiet,
                                    BtnSize::Xs,
                                    move || {
                                        let next = match store.default_posture.get_untracked() {
                                            Posture::Governed => Posture::Smart,
                                            Posture::Smart => Posture::Trusted,
                                            Posture::Trusted => Posture::Governed,
                                        };
                                        store.default_posture.set(next);
                                        store.persist_prefs();
                                        tactile::play(tactile::Click::Toggle);
                                    },
                                )
                            },
                        ))
                        .child(when(
                            move || store.focused().is_some_and(|i| i.snap.queue_pending > 0),
                            move || {
                                caption(move || {
                                    let q =
                                        store.focused().map(|i| i.snap.queue_pending).unwrap_or(0);
                                    format!("· {q} queued")
                                })
                            },
                        ))
                        .child(view().flex_1())
                        .child(
                            caption(move || {
                                if running() {
                                    "↩ queue · ⌘↩ steer · Esc stop"
                                } else if is_cmd() {
                                    "CMD governed shell · ↩ run"
                                } else {
                                    "↩ send · ⇧↩ newline"
                                }
                            })
                            .tabular_nums(),
                        )
                        .child(when(running, {
                            let submit_parts = submit_parts.clone();
                            let steer_parts = steer_parts.clone();
                            let interrupt_parts = interrupt_parts.clone();
                            move || {
                                let queue_btn = if let Some(p) = &submit_parts {
                                    p.bind_trigger(button_sized_view(
                                        "Queue",
                                        Tone::Plain,
                                        BtnSize::Sm,
                                    ))
                                } else {
                                    button_sized("Queue", Tone::Plain, BtnSize::Sm, move || {
                                        submit_action();
                                    })
                                };
                                let steer_btn = if let Some(p) = &steer_parts {
                                    p.bind_trigger(button_sized_view(
                                        "Steer",
                                        Tone::Plain,
                                        BtnSize::Sm,
                                    ))
                                } else {
                                    button_sized("Steer", Tone::Plain, BtnSize::Sm, move || {
                                        store.submit(true);
                                    })
                                };
                                let stop_btn = if let Some(p) = &interrupt_parts {
                                    p.bind_trigger(button_sized_view(
                                        "Stop (Esc)",
                                        Tone::Danger,
                                        BtnSize::Sm,
                                    ))
                                } else {
                                    button_sized(
                                        "Stop (Esc)",
                                        Tone::Danger,
                                        BtnSize::Sm,
                                        move || {
                                            store.interrupt();
                                        },
                                    )
                                };
                                row()
                                    .gap(px(6.0))
                                    .child(queue_btn)
                                    .child(steer_btn.gap(px(5.0)).child(
                                        hardware::transport_symbol(
                                            TransportKind::Play,
                                            ink::klein(),
                                            8.5,
                                        ),
                                    ))
                                    .child(stop_btn.gap(px(5.0)).child(hardware::transport_symbol(
                                        TransportKind::Stop,
                                        ink::danger(),
                                        9.0,
                                    )))
                            }
                        }))
                        .child(when(move || !running(), {
                            let submit_parts = submit_parts.clone();
                            move || {
                                let send_btn = if let Some(p) = &submit_parts {
                                    p.bind_trigger(button_sized_view(
                                        "Send",
                                        Tone::Primary,
                                        BtnSize::Sm,
                                    ))
                                } else {
                                    button_sized("Send", Tone::Primary, BtnSize::Sm, move || {
                                        submit_action();
                                    })
                                };
                                send_btn.gap(px(5.0)).child(hardware::transport_symbol(
                                    TransportKind::Send,
                                    primary_fg(),
                                    9.5,
                                ))
                            }
                        })),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_file_url_handles_spaces_utf8_and_localhost() {
        assert_eq!(
            decode_file_url("file:///tmp/my%20folder/"),
            Some(PathBuf::from("/tmp/my folder"))
        );
        assert_eq!(
            decode_file_url("file://localhost/Users/dev/%E4%B8%AD%E6%96%87"),
            Some(PathBuf::from("/Users/dev/中文"))
        );
        assert_eq!(decode_file_url("https://example.com"), None);
    }

    #[test]
    fn groups_adjacent_read_only_actions_into_action_summary() {
        let mk = |id: &str, name: &str, status: &str| ActionReceipt {
            id: id.into(),
            name: name.into(),
            status: status.into(),
            title: name.into(),
            command: None,
            in_current_turn: true,
        };
        let grouped = group_actions(vec![
            mk("a1", "read_file", "ok"),
            mk("a2", "grep", "ok"),
            mk("a3", "bash", "running"),
            mk("a4", "cat", "ok"),
        ]);
        assert_eq!(grouped.len(), 3);
        assert!(grouped[0].read_only);
        assert_eq!(grouped[0].items.len(), 2);
        assert!(!grouped[1].read_only);
        assert_eq!(grouped[1].items.len(), 1);
        assert!(grouped[2].read_only);
        assert_eq!(grouped[2].items.len(), 1);
    }

    #[test]
    fn workstream_mode_badge_maps_cow_and_detects_git_worktree_fallback() {
        let cow_ws = WorkstreamDto {
            name: "feat".into(),
            scope: "implement".into(),
            persistence: "persistent".into(),
            state: "idle".into(),
            write_mode: "worktree".into(),
            worktree_ref: Some("cow:feat".into()),
            cron_binding: None,
            updated_at: String::new(),
        };
        assert_eq!(workstream_mode_badge(&cow_ws, &[]), ("CoW", false));

        let fallback_branch = BranchInfo {
            name: "feat".into(),
            status: "selected".into(),
            base: None,
            backing_kind: Some(IsolationBacking::GitWorktree),
            workspace_ref: None,
            summary: None,
            diff_summary: None,
            checks_summary: None,
            changed_files: Vec::new(),
            diff_lines: Vec::new(),
        };
        assert_eq!(
            workstream_mode_badge(&cow_ws, &[fallback_branch]),
            ("CoW", true)
        );
    }

    #[test]
    fn slash_and_at_mention_helpers_match_expected_tokens() {
        assert_eq!(matching_slash_commands("/m").len(), 1);
        assert_eq!(matching_slash_commands("/m")[0].command, "/mount");
        assert!(matching_slash_commands("/mount foo").is_empty());

        assert_eq!(active_at_mention("check @src/main"), Some("src/main"));
        assert_eq!(active_at_mention("plain text"), None);
        assert_eq!(active_at_mention("hello\u{3000}world"), None);
        assert_eq!(active_at_mention("hello\u{00a0}world"), None);
        assert_eq!(
            active_at_mention("hello\u{3000}@src/main"),
            Some("src/main")
        );
        assert_eq!(
            replace_active_at_mention("check @src", "src/lib.rs"),
            "check @src/lib.rs "
        );
        assert_eq!(
            replace_active_at_mention("hello\u{3000}@src", "src/lib.rs"),
            "hello\u{3000}@src/lib.rs "
        );
    }

    #[test]
    fn proof_chips_scope_to_current_turn_and_invalidate_superseded_checks() {
        use crate::model::tag_current_turn_actions;

        let u1 = br#"{"version":1,"kind":"message","role":"user","content":"run tests"}
"#;
        let a1 = br#"{"version":1,"kind":"message","role":"assistant","content":"all green"}
"#;
        let u2 = br#"{"version":1,"kind":"message","role":"user","content":"update code"}
"#;
        let a2 = br#"{"version":1,"kind":"message","role":"assistant","content":"updated"}
"#;

        // 1) Earlier turn passed `cargo test`, later turn failed `cargo test` -> no green chip.
        let mut tape = Vec::new();
        tape.extend_from_slice(u1);
        tape.extend_from_slice(a1);
        tape.extend_from_slice(u2);
        tape.extend_from_slice(a2);
        let events = format!(
            "tape:{}\naction:a0\ntape:{}\ntape:{}\naction:a1\ntape:{}\n",
            u1.len(),
            a1.len(),
            u2.len(),
            a2.len(),
        );
        let mut actions = vec![
            ActionReceipt::from_files("a0", "bash", "completed", r#"{"command":"cargo test"}"#),
            ActionReceipt::from_files("a1", "bash", "failed", r#"{"command":"cargo test"}"#),
        ];
        tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
        assert!(collect_proof_chips(&[], &actions).is_empty());

        // 2) Earlier turn passed `cargo test`, later turn edited code without re-running -> no stale chip.
        let mut edited_actions = vec![
            ActionReceipt::from_files("a0", "bash", "completed", r#"{"command":"cargo test"}"#),
            ActionReceipt::from_files(
                "a1",
                "edit_file",
                "completed",
                r#"{"title":"Edit src/lib.rs"}"#,
            ),
        ];
        tag_current_turn_actions(&mut edited_actions, &tape, events.as_bytes());
        assert!(collect_proof_chips(&[], &edited_actions).is_empty());

        // 3) Current turn had a failed `cargo test` then a later passing `cargo test` -> shows `cargo test`.
        let mut single_turn_tape = Vec::new();
        single_turn_tape.extend_from_slice(u1);
        single_turn_tape.extend_from_slice(a1);
        let single_turn_events = format!(
            "tape:{}\naction:a0\naction:a1\naction:a2\ntape:{}\n",
            u1.len(),
            a1.len(),
        );
        let mut retry_pass = vec![
            ActionReceipt::from_files("a0", "bash", "failed", r#"{"command":"cargo test"}"#),
            ActionReceipt::from_files("a1", "edit_file", "completed", "{}"),
            ActionReceipt::from_files("a2", "bash", "completed", r#"{"command":"cargo test"}"#),
        ];
        tag_current_turn_actions(
            &mut retry_pass,
            &single_turn_tape,
            single_turn_events.as_bytes(),
        );
        assert_eq!(
            collect_proof_chips(&[], &retry_pass),
            vec!["cargo test".to_string()]
        );

        // 4) Current turn passed `cargo test` then later failed/running/cancelled -> invalidated.
        for later_status in ["failed", "error", "running", "cancelled"] {
            let mut invalidated = vec![
                ActionReceipt::from_files("a0", "bash", "completed", r#"{"command":"cargo test"}"#),
                ActionReceipt::from_files(
                    "a1",
                    "bash",
                    later_status,
                    r#"{"command":"cargo test"}"#,
                ),
            ];
            let ev = format!(
                "tape:{}\naction:a0\naction:a1\ntape:{}\n",
                u1.len(),
                a1.len()
            );
            tag_current_turn_actions(&mut invalidated, &single_turn_tape, ev.as_bytes());
            assert!(
                collect_proof_chips(&[], &invalidated).is_empty(),
                "status {later_status} must invalidate earlier pass"
            );
        }

        // 5) Branch checks_summary must only produce proof chips on explicit passing summaries.
        let mk_branch = |checks: &str| BranchInfo {
            name: "cand".into(),
            status: "selected".into(),
            base: None,
            backing_kind: None,
            workspace_ref: None,
            summary: None,
            diff_summary: None,
            checks_summary: Some(checks.into()),
            changed_files: Vec::new(),
            diff_lines: Vec::new(),
        };
        assert!(collect_proof_chips(&[mk_branch("cargo test: 2 failed")], &[]).is_empty());
        assert!(
            collect_proof_chips(&[mk_branch("cargo test: 1 passed, 2 failed")], &[]).is_empty()
        );
        assert_eq!(
            collect_proof_chips(
                &[mk_branch(
                    "cargo test ok · cargo clippy: 0 failed, 3 passed"
                )],
                &[]
            ),
            vec![
                "cargo test ok".to_string(),
                "cargo clippy: 0 failed, 3 passed".to_string(),
            ]
        );
    }

    #[test]
    fn handoff_receipt_key_invalidates_across_sources_and_updates() {
        use crate::discovery::{Candidate, HostStatus};
        use crate::state::Instance;

        let mk_instance = |boot: &str, agent: &str, verdict: &str| {
            let mut snap = crate::client::Snapshot {
                agent: agent.into(),
                activity: Activity::Idle,
                ..Default::default()
            };
            snap.messages.push(Message {
                role: Role::Assistant,
                text: verdict.into(),
            });
            Instance {
                candidate: Candidate {
                    runtime_dir: PathBuf::from(format!("/tmp/{boot}")),
                    status: HostStatus {
                        version: 2,
                        local_attachment_protocol_version: 4,
                        boot_id: boot.into(),
                        pid: 1,
                        readiness: "ready".into(),
                        socket: PathBuf::from(format!("/tmp/{boot}/Alan OS/namespace.ap.sock")),
                    },
                },
                agent: Some(agent.into()),
                focus_epoch: 0,
                link: Link::Live,
                snap,
                live: String::new(),
                output_watermark: 0,
                managed: false,
                ephemeral: false,
                project_name: None,
                project_dir: None,
                posture: String::new(),
            }
        };

        let a = mk_instance("boot-a", "/agent/1", "Done A");
        let b = mk_instance("boot-b", "/agent/1", "Done A");
        let ra = build_handoff_receipt(&a).expect("receipt A");
        let rb = build_handoff_receipt(&b).expect("receipt B");
        assert_ne!(handoff_receipt_key(&ra), handoff_receipt_key(&rb));

        let mut same_boot_other_agent = mk_instance("boot-a", "/agent/2", "Done A");
        let r_other_agent =
            build_handoff_receipt(&same_boot_other_agent).expect("receipt other agent");
        assert_ne!(
            handoff_receipt_key(&ra),
            handoff_receipt_key(&r_other_agent)
        );

        same_boot_other_agent
            .snap
            .actions
            .push(ActionReceipt::from_files(
                "a0",
                "bash",
                "completed",
                r#"{"command":"cargo test"}"#,
            ));
        let r_with_proof =
            build_handoff_receipt(&same_boot_other_agent).expect("receipt with proof");
        assert_ne!(
            handoff_receipt_key(&r_other_agent),
            handoff_receipt_key(&r_with_proof)
        );
    }

    #[test]
    fn action_group_key_invalidates_across_sources_and_action_contents() {
        let g1 = ActionGroup {
            id: "a0".into(),
            read_only: true,
            items: vec![ActionReceipt::from_files(
                "a0",
                "read_file",
                "completed",
                r#"{"title":"Read src/a.rs"}"#,
            )],
        };
        let g2 = ActionGroup {
            id: "a0".into(),
            read_only: true,
            items: vec![ActionReceipt::from_files(
                "a0",
                "read_file",
                "completed",
                r#"{"title":"Read src/b.rs"}"#,
            )],
        };
        // Different Agent Process / instance scopes with identical group IDs/sizes/running counts
        // must produce distinct keys.
        assert_ne!(
            action_group_key(&("boot-a|/agent/1".into(), g1.clone())),
            action_group_key(&("boot-b|/agent/1".into(), g1.clone())),
        );
        // Same scope with different rendered action content must also invalidate.
        assert_ne!(
            action_group_key(&("boot-a|/agent/1".into(), g1)),
            action_group_key(&("boot-a|/agent/1".into(), g2)),
        );
    }

    #[test]
    fn active_posture_label_maps_known_values_and_tty_fallback() {
        assert_eq!(active_posture_label("governed", false), "Governed");
        assert_eq!(active_posture_label("confined-smart", false), "Smart");
        assert_eq!(active_posture_label("unconfined", false), "Trusted");
        assert_eq!(active_posture_label("", true), "Terminal");
        assert_eq!(active_posture_label("", false), "Active");
    }

    #[test]
    fn fresh_idle_session_with_static_metadata_does_not_emit_handoff_receipt() {
        use crate::discovery::{Candidate, HostStatus};
        use crate::state::Instance;

        let mut inst = Instance {
            candidate: Candidate {
                runtime_dir: PathBuf::from("/tmp/quick"),
                status: HostStatus {
                    version: 2,
                    local_attachment_protocol_version: 4,
                    boot_id: "boot-quick".into(),
                    pid: 1,
                    readiness: "ready".into(),
                    socket: PathBuf::from("/tmp/quick/Alan OS/namespace.ap.sock"),
                },
            },
            agent: Some("/agent/root".into()),
            focus_epoch: 0,
            link: Link::Live,
            snap: crate::client::Snapshot {
                agent: "/agent/root".into(),
                activity: Activity::Idle,
                telemetry: TurnTelemetry {
                    elapsed_ms: Some(1000),
                    cost_usd: Some(0.0),
                    isolation: Some(IsolationBacking::Shared),
                    ..Default::default()
                },
                ..Default::default()
            },
            live: String::new(),
            output_watermark: 0,
            managed: true,
            ephemeral: true,
            project_name: Some("Quick Chat".into()),
            project_dir: None,
            posture: "governed".into(),
        };

        assert!(is_empty_live_session(&inst));
        assert_eq!(build_handoff_receipt(&inst), None);

        inst.snap.telemetry.turns = Some(1);
        assert!(build_handoff_receipt(&inst).is_some());

        inst.snap.telemetry.turns = None;
        inst.snap.messages.push(Message {
            role: Role::Assistant,
            text: "Hello!".into(),
        });
        assert!(!is_empty_live_session(&inst));
        assert!(build_handoff_receipt(&inst).is_some());
    }
}
