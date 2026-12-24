use crate::agent_bridge::{base_state, ids};
use crate::components::*;
use crate::model::{Activity, RequestKind, is_reject};
use crate::state::{Store, preview};
use crate::{components, decision, state, tape_view};
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, OffPageDescriptor};
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, DialogPartsConfig, DisclosureParts, DisclosurePartsConfig,
    InputPartsConfig, LayerDismissReason, StatusParts, StatusPartsConfig, TabsPartsConfig,
    use_button_parts, use_dialog_parts, use_disclosure_parts, use_input_parts, use_layer_stack,
    use_part, use_revealed_scope_unit, use_status_parts, use_tabs_parts,
};
use serde_json::{Value, json};

/// Unified `Esc` LIFO cascade routed through `AgentLayerStack`:
/// `confirm_quit` -> `mount_picker` -> `open_prompt` -> `palette` -> `settings` ->
/// `yield_inspect` -> `StageTab::Conversation` -> interrupt running agent.
pub(crate) fn handle_escape(store: Store) {
    if store.desktop.menu.get_untracked().is_some() {
        store.desktop.menu.set(None);
        return;
    }
    if store.update_modal_open.get_untracked() {
        store.close_update_modal();
        return;
    }

    if let Some(layers) = use_layer_stack()
        && layers.dismiss_top(LayerDismissReason::EscapeKey).is_some()
    {
        return;
    }
    if store.mount_picker_open.get_untracked() {
        store.close_mount_picker();
        return;
    }
    if store.palette_open.get_untracked() {
        store.close_palette();
        return;
    }
    if store.workstream_form_open.get_untracked() {
        store.workstream_form_open.set(false);
        return;
    }
    if store.desktop.delegation.get_untracked() {
        store.desktop.delegation.set(false);
        return;
    }
    if store.desktop.agents_monitor.get_untracked() {
        store.desktop.agents_monitor.set(false);
        return;
    }
    if store.stage_obscured() {
        if store.active_diff().is_some() {
            store.reveal_bound_agent();
        }
        return;
    }
    if store.stage_tab.get_untracked() != state::StageTab::Conversation {
        store.stage_tab.set(state::StageTab::Conversation);
    } else if store
        .focused()
        .is_some_and(|i| i.snap.activity == Activity::Running)
    {
        store.interrupt();
    }
}

fn respond_current_yield_choice(store: Store, want_reject: bool, fallback: &'static str) {
    if let Some((_, _, att)) = store.current_yield() {
        let choice = att
            .request
            .choices()
            .into_iter()
            .find(|c| is_reject(c) == want_reject)
            .unwrap_or_else(|| fallback.into());
        store.respond(&att, &choice);
    }
}

fn current_status_word(store: Store) -> String {
    if let Some(i) = store.focused() {
        return components::status_word(&i.state_text()).to_string();
    }
    if store.is_starting_selected_project() {
        return "starting".to_string();
    }
    if store.focused_project().is_some() {
        return "idle".to_string();
    }
    String::new()
}

pub(crate) fn register_yield_and_topbar_controls(store: Store) {
    let _ = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::YIELD_INSPECT_OPEN,
            "Yield Inspect",
            move || untracked(|| store.yield_inspect_open.try_get()).unwrap_or(false),
            move |open| {
                store.yield_inspect_open.set(open);
                Ok(())
            },
        )
        .section("Yield")
        .reveals(true)
        .off_page(vec![
            OffPageDescriptor::new("status")
                .id(ids::YIELD_INSPECT_DETAIL)
                .label("Yield Inspect Detail")
                .section("Yield"),
        ]),
    );
    if let Some(layers) = use_layer_stack() {
        layers.register_layer(
            "alan.yield.inspect_open",
            store.yield_inspect_open,
            move |_reason| {
                store.yield_inspect_open.set(false);
            },
        );
    }
    use_revealed_scope_unit(
        move || store.yield_inspect_open.get(),
        move || {
            let _ = use_status_parts(
                StatusPartsConfig::new(
                    ids::YIELD_INSPECT_DETAIL,
                    "Yield Inspect Detail",
                    move || {
                        untracked(|| {
                            let mut map = base_state(ids::YIELD_INSPECT_DETAIL);
                            if let Some((_, _, att)) = store.current_yield() {
                                map.insert("title".into(), Value::String(att.request.title));
                                map.insert(
                                    "detail".into(),
                                    att.request.detail.map_or(Value::Null, Value::String),
                                );
                                map.insert(
                                    "reason".into(),
                                    att.request.reason.map_or(Value::Null, Value::String),
                                );
                                map.insert(
                                    "capability".into(),
                                    att.request.capability.map_or(Value::Null, Value::String),
                                );
                            }
                            map
                        })
                    },
                )
                .section("Yield")
                .reveal_by(ids::YIELD_INSPECT_OPEN, true),
            );
        },
    );

    let _ = use_status_parts(
        StatusPartsConfig::new(ids::YIELD_CURRENT, "Active Yield Summary", move || {
            untracked(|| {
                let mut map = base_state(ids::YIELD_CURRENT);
                let len = store.attention().len();
                map.insert("count".into(), json!(len));
                if let Some((idx, _, att)) = store.current_yield() {
                    map.insert("index".into(), json!(idx));
                    map.insert("instance_key".into(), Value::String(att.key));
                    map.insert("request_id".into(), Value::String(att.request.id));
                    map.insert("source".into(), Value::String(att.source));
                    map.insert("title".into(), Value::String(att.request.title));
                    map.insert("instance".into(), Value::String(att.instance_label));
                    map.insert("agent".into(), Value::String(att.agent));
                    map.insert(
                        "kind".into(),
                        Value::String(
                            match att.request.kind {
                                RequestKind::Confirmation => "confirmation",
                                _ => "input",
                            }
                            .to_string(),
                        ),
                    );
                } else {
                    map.insert("title".into(), Value::Null);
                }
                map
            })
        })
        .section("Yield")
        .text_fn(move || {
            untracked(|| {
                store
                    .current_yield()
                    .map(|(idx, len, att)| {
                        vec![format!(
                            "[{}/{}] {} · {}",
                            idx + 1,
                            len,
                            att.instance_label,
                            att.request.title
                        )]
                    })
                    .unwrap_or_default()
            })
        }),
    );

    for (id, label, next) in [
        (ids::YIELD_NEXT, "Next Yield", true),
        (ids::YIELD_PREV, "Previous Yield", false),
    ] {
        let _ = use_button_parts(
            ButtonPartsConfig::new(id, label, move || {
                if next {
                    store.next_yield();
                } else {
                    store.prev_yield();
                }
                Ok(())
            })
            .section("Yield"),
        );
    }

    let _ = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_JUMP, "Jump to Yield", move |_, _| {
            let Some((_, _, att)) = untracked(|| store.current_yield()) else {
                return ActionOutcome::Error("no active yield request".into());
            };
            store.jump_to_yield(&att);
            ActionOutcome::Ok
        })
        .section("Yield")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                store.jump_to_yield(&att);
            }
            Ok(())
        }),
    );

    let _ = use_input_parts(
        InputPartsConfig::new(
            ids::YIELD_ANSWER_DRAFT,
            "Yield Answer Draft",
            move || untracked(|| store.answer_draft.try_get()).unwrap_or_default(),
            move |next| {
                store.answer_draft.set(next.to_string());
                Ok(())
            },
        )
        .section("Yield")
        .on_clear(move || {
            store.answer_draft.set(String::new());
            Ok(())
        }),
    );

    for (id, label, confirm_msg, want_reject, fallback) in [
        (
            ids::YIELD_APPROVE,
            "Approve Yield",
            "Approve the referenced Alan yield request?",
            false,
            "approve",
        ),
        (
            ids::YIELD_DENY,
            "Deny Yield",
            "Deny the referenced Alan yield request?",
            true,
            "reject",
        ),
    ] {
        let _ = use_button_parts(
            ButtonPartsConfig::with_args(id, label, move |_, args| {
                let pending = untracked(|| store.attention());
                let (att, choice_override) = match resolve_confirmed_yield_target(&pending, args) {
                    Ok(target) => target,
                    Err(msg) => return ActionOutcome::Error(msg),
                };
                let choice = choice_override
                    .filter(|s| is_reject(s) == want_reject)
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        att.request
                            .choices()
                            .into_iter()
                            .find(|c| is_reject(c) == want_reject)
                    })
                    .unwrap_or_else(|| fallback.into());
                store.respond(att, &choice);
                ActionOutcome::Ok
            })
            .section("Yield")
            .confirm(confirm_msg)
            .on_ui_press(move || {
                respond_current_yield_choice(store, want_reject, fallback);
                Ok(())
            }),
        );
    }

    let _ = use_button_parts(
        ButtonPartsConfig::with_args(ids::YIELD_ANSWER, "Submit Yield Answer", move |_, args| {
            let pending = untracked(|| store.attention());
            let (att, answer_override) = match resolve_confirmed_yield_target(&pending, args) {
                Ok(target) => target,
                Err(msg) => return ActionOutcome::Error(msg),
            };
            let Some(answer) = answer_override.filter(|s| !s.trim().is_empty()) else {
                return ActionOutcome::Error(
                    "confirmed yield answer requires explicit non-empty `answer`".into(),
                );
            };
            store.respond(att, answer);
            ActionOutcome::Ok
        })
        .section("Yield")
        .confirm("Submit answer to the referenced Alan yield request?")
        .on_ui_press(move || {
            if let Some((_, _, att)) = store.current_yield() {
                let ans = store.answer_draft.get_untracked();
                if !ans.trim().is_empty() {
                    store.respond(&att, &ans);
                }
            }
            Ok(())
        }),
    );

    let _ = use_status_parts(
        StatusPartsConfig::new(ids::TOPBAR_STATUS, "Session Status", move || {
            untracked(|| {
                let mut map = base_state(ids::TOPBAR_STATUS);
                map.insert("status".into(), Value::String(current_status_word(store)));
                map
            })
        })
        .section("Stage")
        .text_fn(move || vec![untracked(|| current_status_word(store))]),
    );

    let _ = use_tabs_parts(
        TabsPartsConfig::from_choice(ids::STAGE_TAB, "Stage Tab", store.stage_tab, move |next| {
            store.stage_tab.set(next);
            Ok(())
        })
        .section("Stage")
        .off_page_for("tape", tape_view::tape_filter_off_page()),
    );
}

pub(crate) fn resolve_confirmed_yield_target<'a, 'b>(
    pending: &'a [state::Attention],
    args: &'b [Value],
) -> Result<(&'a state::Attention, Option<&'b str>), String> {
    let Some(obj) = args.first().and_then(Value::as_object) else {
        return Err(
            "yield confirmation requires target identity object {\"instance_key\", \"agent\", \"request_id\"}"
                .to_string(),
        );
    };
    let req_field = |primary: &str, alias: Option<&str>| -> Option<&str> {
        obj.get(primary)
            .or_else(|| alias.and_then(|k| obj.get(k)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let Some(instance_key) = req_field("instance_key", Some("key")) else {
        return Err("yield confirmation requires non-empty `instance_key`".to_string());
    };
    let Some(agent) = req_field("agent", None) else {
        return Err("yield confirmation requires non-empty `agent`".to_string());
    };
    let Some(request_id) = req_field("request_id", Some("requestId")) else {
        return Err("yield confirmation requires non-empty `request_id`".to_string());
    };
    let att = pending
        .iter()
        .find(|a| a.key == instance_key && a.agent == agent && a.request.id == request_id)
        .ok_or_else(|| {
            format!("stale or unknown yield target ({instance_key} · {agent} · {request_id})")
        })?;
    let value_override = obj
        .get("choice")
        .or_else(|| obj.get("answer"))
        .and_then(Value::as_str)
        .or_else(|| args.get(1).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok((att, value_override))
}

fn register_dismiss_dialog(
    id: &'static str,
    label: &'static str,
    section: &'static str,
    is_open: impl Fn() -> bool + Send + Sync + 'static,
    on_close: impl Fn() + Send + Sync + 'static,
) {
    let _ = use_dialog_parts(
        DialogPartsConfig::new(id, label, is_open, move |open| {
            if !open {
                on_close();
            }
        })
        .section(section),
    );
}

pub(crate) fn register_open_prompt_control(store: Store) {
    register_dismiss_dialog(
        ids::OPEN_PROMPT_DIALOG,
        "Open Project Sheet",
        "Project",
        move || store.open_prompt.try_get().is_some_and(|opt| opt.is_some()),
        move || store.close_open_prompt(),
    );
}

pub(crate) fn register_confirm_quit_control(store: Store) {
    register_dismiss_dialog(
        ids::CONFIRM_QUIT,
        "Quit Confirmation",
        "App",
        move || store.confirm_quit.try_get().unwrap_or(false),
        move || store.cancel_shutdown(),
    );
}

pub(crate) fn register_confirm_action_control(store: Store) {
    register_dismiss_dialog(
        ids::CONFIRM_ACTION,
        "Confirm Destructive Action",
        "App",
        move || store.confirm_action.try_get().is_some_and(|o| o.is_some()),
        move || store.cancel_confirm(),
    );
}

pub(crate) fn shortcuts(store: Store) {
    on_key("mod+k", move |_| {
        if store.palette_open.get_untracked() {
            store.close_palette();
        } else {
            store.open_palette();
        }
    });
    on_key("mod+e", move |_| store.quick("Agent"));
    on_key("mod+shift+e", move |_| store.quick("Go to"));
    on_key("mod+shift+m", move |_| store.toggle_mount_picker());
    on_key("mod+o", move |_| store.pick_project());
    on_key("mod+0", move |_| store.toggle_desktop());
    on_key("mod+,", move |_| {
        if store.settings_open.get_untracked() {
            store.close_settings();
        } else {
            store.open_settings();
        }
    });
    on_key("mod+\\", move |_| store.toggle_inspector_tab());
    on_key("mod+i", move |_| store.toggle_inspector_tab());
    on_key("mod+d", move |_| store.show_diff());
    on_key("mod+t", move |_| {
        let next = match store.stage_tab.get_untracked() {
            state::StageTab::Tape => state::StageTab::Conversation,
            _ => state::StageTab::Tape,
        };
        store.open_stage_tab(next);
    });
    on_key("mod+.", move |_| {
        if !store.stage_obscured() {
            store.interrupt();
        }
    });
    on_key("mod+j", move |_| store.cycle_and_jump_yield());
    on_key("mod+shift+c", move |_| store.copy_attach());
    on_key("mod+shift+l", move |_| store.cycle_theme());
    on_key("mod+r", move |_| {
        store.scan();
        store.refresh_projects();
    });
    for n in 1..=9usize {
        on_key(format!("mod+{n}").as_str(), move |_| {
            let project_key = store
                .projects
                .with_untracked(|list| list.get(n - 1).map(|p| p.project_key.clone()));
            if let Some(pk) = project_key {
                store.select_project(&pk);
                return;
            }
            let key = store
                .instances
                .with_untracked(|list| list.get(n - 1).map(|i| i.key().to_string()));
            if let Some(k) = key {
                store.select_instance(&k);
            }
        });
    }
    on_key_with(
        "escape",
        KeyOptions {
            when: When::Always,
            over_focused: OverFocused::Always,
            ..Default::default()
        },
        move |_| handle_escape(store),
    );
}

/// A non-modal continuation of the Agents control. Dismissal hides only the
/// current set of requests. New requests and explicit Inspect reopen the card.
pub(crate) fn yield_notification(store: Store) -> View {
    let dismissed = signal(Vec::<String>::new());
    let pending = computed(move || {
        store
            .background_attention()
            .iter()
            .map(state::Attention::identity)
            .collect::<Vec<_>>()
    });
    let yield_current_parts = use_part::<StatusParts>(ids::YIELD_CURRENT);
    let yield_prev_parts = use_part::<ButtonParts>(ids::YIELD_PREV);
    let yield_next_parts = use_part::<ButtonParts>(ids::YIELD_NEXT);
    let yield_approve_parts = use_part::<ButtonParts>(ids::YIELD_APPROVE);
    let yield_deny_parts = use_part::<ButtonParts>(ids::YIELD_DENY);
    let yield_inspect_parts = use_part::<DisclosureParts>(ids::YIELD_INSPECT_OPEN);
    let yield_jump_parts = use_part::<ButtonParts>(ids::YIELD_JUMP);

    let notification = when(
        move || {
            pending.with(|ids| {
                !ids.is_empty()
                    && (store.yield_inspect_open.get()
                        || dismissed.with(|hidden| ids.iter().any(|id| !hidden.contains(id))))
            })
        },
        move || {
            let bound_btn = |parts: &Option<ButtonParts>,
                             label: &'static str,
                             tone: Tone,
                             fallback: fn(Store)| {
                if let Some(p) = parts {
                    p.bind_trigger_with_presence(button_sized_view(label, tone, BtnSize::Xs))
                } else {
                    button_sized(label, tone, BtnSize::Xs, move || fallback(store))
                }
            };
            let prev_btn = bound_btn(&yield_prev_parts, "‹", Tone::Quiet, |s| s.prev_yield());
            let next_btn = bound_btn(&yield_next_parts, "›", Tone::Quiet, |s| s.next_yield());
            let inspect_label = move || {
                if store.yield_inspect_open.get() {
                    "Hide"
                } else {
                    "Inspect"
                }
            };
            let inspect_btn = if let Some(d) = &yield_inspect_parts {
                d.bind_trigger(
                    button_sized_view(inspect_label, Tone::Plain, BtnSize::Xs),
                    "Inspect Yield",
                )
            } else {
                button_sized(inspect_label, Tone::Plain, BtnSize::Xs, move || {
                    store.yield_inspect_open.update(|v| *v = !*v);
                })
            };
            let jump_btn = bound_btn(&yield_jump_parts, "Jump ↗", Tone::Plain, |s| {
                if let Some((_, _, att)) = s.current_yield() {
                    s.jump_to_yield(&att);
                }
            });

            let heading = row()
                .gap(px(7.))
                .h(px(28.))
                .child(components::status_dot(7., ink::wait))
                .child(
                    text(move || {
                        store
                            .current_yield()
                            .map(|(_, _, att)| {
                                if store.yield_inspect_open.get() {
                                    format!("{} · {}", att.instance_label, att.agent)
                                } else {
                                    format!(
                                        "{} · {}",
                                        att.instance_label,
                                        preview(&att.request.title, 64)
                                    )
                                }
                            })
                            .unwrap_or_default()
                    })
                    .text_size(px(components::ts::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink::text)
                    .flex_1()
                    .truncate()
                    .min_w(px(0.0)),
                )
                .child(when(move || store.attention().len() > 1, {
                    move || {
                        row()
                            .gap(px(2.0))
                            .child(prev_btn.clone())
                            .child(
                                text(move || {
                                    store
                                        .current_yield()
                                        .map(|(idx, len, _)| format!("{} of {}", idx + 1, len))
                                        .unwrap_or_default()
                                })
                                .font_family(MONO)
                                .tabular_nums()
                                .text_size(px(components::ts::CAPTION))
                                .text_color(ink::muted),
                            )
                            .child(next_btn.clone())
                    }
                }))
                .child(
                    row()
                        .w(px(26.))
                        .h(px(26.))
                        .justify_center()
                        .rounded(px(R_SM))
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label("Dismiss notification")
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .on_press(move || {
                            dismissed.set(pending.get_untracked());
                            store.yield_inspect_open.set(false);
                        })
                        .child(symbol(
                            include_str!("../assets/iconmcp/close.path"),
                            ink::muted,
                        )),
                );
            let actions = row()
                .gap(px(5.))
                .child(when(
                    move || {
                        !store.yield_inspect_open.get()
                            && store.current_yield().is_some_and(|(_, _, a)| {
                                a.request.kind == RequestKind::Confirmation
                            })
                    },
                    {
                        let yield_approve_parts = yield_approve_parts.clone();
                        let yield_deny_parts = yield_deny_parts.clone();
                        move || {
                            let decision_btn =
                                |parts: &Option<ButtonParts>,
                                 label: &'static str,
                                 tone: Tone,
                                 want_reject: bool,
                                 fallback: &'static str| {
                                    if let Some(p) = parts {
                                        p.bind_trigger(button_sized_view(label, tone, BtnSize::Xs))
                                    } else {
                                        button_sized(label, tone, BtnSize::Xs, move || {
                                            respond_current_yield_choice(
                                                store,
                                                want_reject,
                                                fallback,
                                            );
                                        })
                                    }
                                };
                            row()
                                .gap(px(4.0))
                                .child(decision_btn(
                                    &yield_approve_parts,
                                    "Approve",
                                    Tone::Primary,
                                    false,
                                    "approve",
                                ))
                                .child(decision_btn(
                                    &yield_deny_parts,
                                    "Deny",
                                    Tone::Danger,
                                    true,
                                    "reject",
                                ))
                        }
                    },
                ))
                .child(view().flex_1())
                .child(inspect_btn)
                .child(jump_btn)
                .child(kbd(
                    crate::platform_chrome::PlatformChrome::current().mod_key("J")
                ));
            let mut bar = column()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(10.))
                .gap(px(6.))
                .child(heading)
                .child(actions);
            if let Some(st) = &yield_current_parts {
                bar = st.bind_status(bar);
            }

            let inspect_panel = when(move || store.yield_inspect_open.get(), {
                let yield_inspect_parts = yield_inspect_parts.clone();
                move || {
                    let list = scroll().max_h(px(396.)).child(each(
                        move || {
                            store
                                .current_yield()
                                .map(|(_, _, att)| vec![att])
                                .unwrap_or_default()
                        },
                        |att: &state::Attention| att.identity(),
                        {
                            move |item: ReadSignal<state::Attention>, _| {
                                let att = item.get();
                                let mut box_col =
                                    column().px(px(14.0)).py(px(10.0)).gap(px(8.0)).child(
                                        body(att.request.title.clone())
                                            .font_weight(FontWeight::SEMIBOLD),
                                    );
                                if let Some(detail) = att.request.detail.clone() {
                                    box_col = box_col.child(small(detail));
                                }
                                if let Some(reason) = att.request.reason.clone() {
                                    box_col = box_col.child(caption(format!("Why: {reason}")));
                                }
                                if let Some(cap) = att.request.capability.clone() {
                                    box_col = box_col.child(mono(format!("Capability: {cap}")));
                                }
                                column()
                                    .child(hairline())
                                    .child(box_col.child(decision::answers(store, &att)))
                            }
                        },
                    ));
                    if let Some(d) = &yield_inspect_parts {
                        d.bind_content(list)
                    } else {
                        list
                    }
                }
            });

            card()
                .w(px(376.))
                .rounded(px(11.))
                .border_color(ink::line_strong)
                .shadow(floating())
                .child(bar)
                .child(inspect_panel)
        },
    );
    view()
        .absolute()
        .left(crate::desktop::monitor_left)
        .top(px(0.))
        .child(notification)
}

#[cfg(test)]
mod escape_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn escape_dismisses_mount_picker_and_palette_cleanly_without_layer_stack() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.stage_tab.set(state::StageTab::Tape);
            store.choosing_boot.set(Some(PathBuf::from("/tmp/proj")));
            store.palette_query.set("agent".into());
            store.palette_open.set(true);
            store.mount_picker_query.set("~/src".into());
            store.mount_picker_open.set(true);

            // First Esc closes Mount Picker only; Palette and StageTab stay untouched.
            handle_escape(store);
            assert!(!store.mount_picker_open.get_untracked());
            assert!(store.mount_picker_query.get_untracked().is_empty());
            assert!(store.palette_open.get_untracked());
            assert_eq!(store.stage_tab.get_untracked(), state::StageTab::Tape);

            // Second Esc closes Quick Open and clears query + choosing_boot; StageTab stays Tape.
            handle_escape(store);
            assert!(!store.palette_open.get_untracked());
            assert!(store.palette_query.get_untracked().is_empty());
            assert!(store.choosing_boot.get_untracked().is_none());
            assert_eq!(store.stage_tab.get_untracked(), state::StageTab::Tape);
        });
    }

    #[test]
    fn settings_close_dismisses_tile_even_when_adjacent_agent_is_focused() {
        use crate::desktop::Target;
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });
        let agent_id = harness.with_agent(move |_| {
            store.open_tile(Target::Agent("boot-1".into(), "/agent/1".into()), false);
            let agent_id = store.desktop.active_id().expect("agent tile");
            store.open_settings_tab(state::SettingsTab::General);
            assert!(store.desktop.contains(&Target::Settings));
            // Clicking the agent tile keeps Settings open on the board.
            store.activate(agent_id);
            assert!(!store.settings_open.get_untracked());
            assert!(store.desktop.contains(&Target::Settings));
            // Explicit close_settings() removes Settings even while focus is on the Agent tile.
            store.close_settings();
            assert!(!store.desktop.contains(&Target::Settings));
            agent_id
        });
        // Explicit `settings_open = false` transition also removes Settings when focus is on Agent.
        harness.with_agent(move |_| {
            store.open_settings_tab(state::SettingsTab::General);
            assert!(store.settings_open.get_untracked());
            store.activate(agent_id);
        });
        harness.with_agent(move |_| {
            assert!(store.desktop.contains(&Target::Settings));
            store.settings_open.set(true);
        });
        harness.with_agent(move |_| {
            store.settings_open.set(false);
        });
        harness.flush_tasks();
        harness.with_agent(move |_| {
            assert!(!store.desktop.contains(&Target::Settings));
        });
    }
}
