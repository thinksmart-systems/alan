use crate::agent_bridge::{base_state, ids};
use crate::model::{Activity, RequestKind, is_reject};
use crate::state::Store;
use crate::{components, state, tape_view};
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, OffPageDescriptor};
use nsh_ui_sdk::{
    ButtonPartsConfig, DialogPartsConfig, DisclosurePartsConfig, InputPartsConfig,
    LayerDismissReason, StatusPartsConfig, TabsPartsConfig, use_button_parts, use_dialog_parts,
    use_disclosure_parts, use_input_parts, use_layer_stack, use_revealed_scope_unit,
    use_status_parts, use_tabs_parts,
};
use serde_json::{Value, json};

/// Unified `Esc` LIFO cascade routed through `AgentLayerStack`:
/// `confirm_quit` -> `mount_picker` -> `open_prompt` -> `palette` -> `settings` ->
/// `yield_inspect` -> `StageTab::Conversation` -> interrupt running agent.
pub(crate) fn handle_escape(store: Store) {
    if store.desktop.point.with_untracked(Option::is_some) {
        store.desktop.point.set(None);
        return;
    }
    if store.desktop.menu.get_untracked().is_some() {
        store.desktop.menu.set(None);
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
    if store.desktop.scope_open.get_untracked() {
        store.desktop.scope_open.set(false);
        return;
    }
    if store.exit_monitor() {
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
    if !want_reject && store.composer_typing_guarded() {
        return;
    }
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
                if open {
                    if let Some((_, _, att)) = store.current_yield() {
                        store.review_yield(&att);
                    }
                } else {
                    store.yield_inspect_open.set(false);
                }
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
            if next == state::StageTab::Usage {
                store.refresh_quotas_if_stale(crate::model::QUOTA_SWR_STALE_SECS);
            }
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

impl Store {
    /// NSH dispatches window shortcuts before a focused input. Consume these
    /// while the picker owns the desktop, keeping Escape available to dismiss it.
    pub(crate) fn workbench_action(self, action: impl Fn() + 'static) -> impl Fn() + 'static {
        move || {
            if self.desktop.point.with_untracked(Option::is_none) {
                action();
            }
        }
    }

    pub(crate) fn workbench_key(self, key: &str, action: impl Fn() + 'static) {
        let guarded = self.workbench_action(action);
        on_key(key, move |_| guarded());
    }
}

pub(crate) fn shortcuts(store: Store) {
    store.workbench_key("mod+k", move || {
        if store.palette_open.get_untracked() {
            store.close_palette();
        } else {
            store.open_palette();
        }
    });
    store.workbench_key("mod+shift+r", move || crate::desktop::point::open(store));
    store.workbench_key("mod+e", move || store.quick("Agent"));
    store.workbench_key("mod+shift+e", move || store.quick("Go to"));
    store.workbench_key("mod+shift+m", move || store.toggle_mount_picker());
    store.workbench_key("mod+o", move || store.pick_project());
    store.workbench_key("mod+0", move || store.toggle_desktop());
    store.workbench_key("mod+,", move || {
        if store.settings_open.get_untracked() {
            store.close_settings();
        } else {
            store.open_settings();
        }
    });
    store.workbench_key("mod+\\", move || store.toggle_inspector_tab());
    store.workbench_key("mod+i", move || store.toggle_inspector_tab());
    store.workbench_key("mod+d", move || store.show_diff());
    store.workbench_key("mod+t", move || {
        let next = match store.stage_tab.get_untracked() {
            state::StageTab::Tape => state::StageTab::Conversation,
            _ => state::StageTab::Tape,
        };
        store.open_stage_tab(next);
    });
    store.workbench_key("mod+.", move || {
        if !store.stage_obscured() {
            store.interrupt();
        }
    });
    store.workbench_key("mod+j", move || store.cycle_and_jump_yield());
    store.workbench_key("mod+shift+c", move || store.copy_attach());
    store.workbench_key("mod+shift+l", move || store.cycle_theme());
    store.workbench_key("mod+r", move || {
        store.scan();
        store.refresh_projects();
    });
    for n in 1..=9usize {
        store.workbench_key(format!("mod+{n}").as_str(), move || {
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

#[cfg(test)]
#[test]
fn typing_guard_blocks_approval_but_allows_deny() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut i = crate::agent_bridge::tests::mock_live_instance("vm", "/agent/1", "/agent/1");
        i.snap
            .requests
            .push(crate::model::PendingRequest::from_files(
                "r1",
                "confirmation",
                "Continue?",
                "{}",
            ));
        store.instances.set(vec![i]);
        let mut rx = store.record_intents();
        store.mark_composer_typing();
        respond_current_yield_choice(store, false, "approve");
        assert!(rx.try_recv().is_err());
        respond_current_yield_choice(store, true, "reject");
        let reply = rx.try_recv();
        assert!(
            matches!(reply, Ok(crate::worker::Intent::Respond { bytes, .. })
            if bytes == br#"{"choice":"reject"}"#)
        );
    });
}
