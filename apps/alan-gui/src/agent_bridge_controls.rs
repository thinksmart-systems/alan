//! Channel B `alan.viewport.*` presentation controls and secondary stage selectors.

use std::sync::Arc;

use nsh_core::prelude::untracked;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, AgentRegistry, ComponentDescriptor};
use nsh_ui_sdk::{AgentControlHandle, AgentScope, register_control_in, with_agent_scope};
use serde_json::{Value, json};

use nsh_ui_sdk::AgentChoice;

use crate::state::{DrawerTab, StageTab, Store};

use super::{base_state, emit_change_if_diff, ids, record_control_handle};

fn register_bridge_control(
    registry: &AgentRegistry,
    section: &str,
    descriptor: ComponentDescriptor,
) -> AgentControlHandle {
    let handle = with_agent_scope(AgentScope::section(section), || {
        register_control_in(registry, descriptor)
    });
    record_control_handle(&handle);
    handle
}

#[allow(clippy::too_many_arguments)]
fn register_bool(
    registry: &AgentRegistry,
    id: &'static str,
    label: &'static str,
    section: &'static str,
    component: &'static str,
    state_key: &'static str,
    action: &'static str,
    reveals: bool,
    get: impl Fn() -> bool + Send + Sync + 'static,
    set: impl Fn(bool) + Send + Sync + 'static,
) {
    let get = Arc::new(get);
    let get_state = Arc::clone(&get);
    let mut desc = ComponentDescriptor::new(component)
        .id(id)
        .label(label)
        .auto_observe(true)
        .controlled_keys([state_key])
        .state_fn(move || {
            let mut map = base_state(id);
            map.insert(state_key.to_string(), Value::Bool(get_state()));
            map
        })
        .action_with_context(action, move |ctx, args| {
            let Some(next) = args.first().and_then(Value::as_bool) else {
                return ActionOutcome::Error("expected boolean".to_string());
            };
            let prev = get();
            set(next);
            emit_change_if_diff(ctx, state_key, Value::Bool(prev), Value::Bool(next));
            ActionOutcome::Ok
        });
    if reveals {
        desc = desc.reveals(true);
    }
    register_bridge_control(registry, section, desc);
}

#[allow(clippy::too_many_arguments)]
fn register_choice(
    registry: &AgentRegistry,
    id: &'static str,
    label: &'static str,
    section: &'static str,
    component: &'static str,
    reveals: bool,
    items: Vec<AgentItem>,
    get: impl Fn() -> &'static str + Send + Sync + 'static,
    set: impl Fn(&str) -> Result<&'static str, String> + Send + Sync + 'static,
) {
    let get = Arc::new(get);
    let get_state = Arc::clone(&get);
    let mut desc = ComponentDescriptor::new(component)
        .id(id)
        .label(label)
        .closed(true)
        .items(items)
        .auto_observe(true)
        .controlled_keys(["value"])
        .state_fn(move || {
            let mut map = base_state(id);
            map.insert("value".to_string(), Value::String(get_state().to_string()));
            map
        })
        .action_with_context("setValue", move |ctx, args| {
            let Some(raw) = args.first().and_then(Value::as_str) else {
                return ActionOutcome::Error("expected string option".to_string());
            };
            let prev = get();
            match set(raw) {
                Ok(next) => {
                    emit_change_if_diff(ctx, "value", json!(prev), json!(next));
                    ActionOutcome::Ok
                }
                Err(msg) => ActionOutcome::Error(msg),
            }
        });
    if reveals {
        desc = desc.reveals(true);
    }
    register_bridge_control(registry, section, desc);
}

pub(super) fn register_viewport_presentation_controls(registry: &AgentRegistry, store: Store) {
    register_bridge_control(
        registry,
        "Viewport",
        ComponentDescriptor::new("button")
            .id(ids::VIEWPORT_NAMESPACE)
            .label("Reveal visible Namespace location")
            .state_fn(|| base_state(ids::VIEWPORT_NAMESPACE))
            .action_with_context("press", move |_, args| {
                let [target] = args else {
                    return ActionOutcome::Error("expected one Namespace target".into());
                };
                if let (Some(boot), Some(tile), Some(path)) = (
                    target["boot_id"].as_str(),
                    target["tile_id"].as_u64(),
                    target["path"].as_str(),
                ) && store.reveal_namespace_page(boot, tile, path)
                {
                    ActionOutcome::Ok
                } else {
                    ActionOutcome::Error("Namespace location is not visible".into())
                }
            }),
    );

    register_choice(
        registry,
        ids::VIEWPORT_STAGE_TAB,
        "Viewport Stage Tab",
        "Viewport",
        "tabs",
        true,
        vec![
            AgentItem::new("conversation", "Chat"),
            AgentItem::new("tape", "Tape"),
            AgentItem::new("changes", "Changes"),
        ],
        move || match untracked(|| store.stage_tab.try_get()).unwrap_or_default() {
            StageTab::Conversation => "conversation",
            StageTab::Tape => "tape",
            StageTab::Changes => "changes",
        },
        move |raw| {
            let next = match raw.trim().to_ascii_lowercase().as_str() {
                "conversation" | "chat" => StageTab::Conversation,
                "tape" => StageTab::Tape,
                "changes" | "diff" => StageTab::Changes,
                _ => return Err(format!("unknown stage tab `{raw}`")),
            };
            store.stage_tab.set(next);
            Ok(match next {
                StageTab::Conversation => "conversation",
                StageTab::Tape => "tape",
                StageTab::Changes => "changes",
            })
        },
    );

    register_bool(
        registry,
        ids::VIEWPORT_BAY_OPEN,
        "Viewport Project Agents Expanded",
        "Viewport",
        "disclosure",
        "open",
        "setOpen",
        true,
        move || untracked(|| store.rack_bay_open.try_get()).unwrap_or(false),
        move |open| {
            if open {
                store.open_rack_bay()
            } else {
                store.close_rack_bay()
            }
        },
    );

    register_bool(
        registry,
        ids::VIEWPORT_INSPECTOR_OPEN,
        "Viewport Inspector Open",
        "Viewport",
        "disclosure",
        "open",
        "setOpen",
        true,
        move || untracked(|| store.drawer_open.try_get()).unwrap_or(false),
        move |open| {
            if open {
                store.open_drawer(store.drawer_tab.get_untracked());
            } else {
                store.close_drawer();
            }
        },
    );

    register_choice(
        registry,
        ids::VIEWPORT_INSPECTOR_TAB,
        "Viewport Inspector Tab",
        "Viewport",
        "tabs",
        true,
        DrawerTab::agent_items(),
        move || {
            untracked(|| store.drawer_tab.try_get())
                .unwrap_or_default()
                .to_wire()
        },
        move |raw| {
            let next = DrawerTab::from_wire(raw)
                .ok_or_else(|| format!("unknown inspector tab `{raw}`"))?;
            store.open_drawer(next);
            Ok(next.to_wire())
        },
    );

    for (id, label, section) in [
        (ids::VIEWPORT_DIFF_FILE, "Viewport Diff File", "Viewport"),
        (ids::STAGE_DIFF_FILE, "Stage Diff File", "Stage"),
    ] {
        register_bridge_control(
            registry,
            section,
            ComponentDescriptor::new("select")
                .id(id)
                .label(label)
                .auto_observe(true)
                .controlled_keys(["value"])
                .state_fn(move || {
                    let mut map = base_state(id);
                    map.insert(
                        "value".into(),
                        untracked(|| store.viewport_diff_file.try_get())
                            .flatten()
                            .map_or(Value::Null, Value::String),
                    );
                    map
                })
                .action_with_context("setValue", move |ctx, args| {
                    let next = match args.first() {
                        Some(Value::String(s)) if !s.trim().is_empty() => {
                            Some(s.trim().to_string())
                        }
                        Some(Value::Null) | Some(Value::String(_)) => None,
                        _ => return ActionOutcome::Error("expected diff file path or null".into()),
                    };
                    if let Some(path) = &next
                        && !untracked(|| store.visible_agent()).is_some_and(|i| {
                            i.snap
                                .branches
                                .iter()
                                .flat_map(|b| &b.changed_files)
                                .any(|f| &f.path == path)
                        })
                    {
                        return ActionOutcome::Error(
                            "File is outside the active Changes view".into(),
                        );
                    }
                    let prev = untracked(|| store.viewport_diff_file.try_get()).flatten();
                    store.viewport_diff_file.set(next.clone());
                    if next.is_some() {
                        store.stage_tab.set(StageTab::Changes);
                    }
                    emit_change_if_diff(
                        ctx,
                        "value",
                        prev.map_or(Value::Null, Value::String),
                        next.map_or(Value::Null, Value::String),
                    );
                    ActionOutcome::Ok
                }),
        );
    }

    for (id, label, section) in [
        (ids::VIEWPORT_TAPE_FRAME, "Viewport Tape Frame", "Viewport"),
        (ids::STAGE_TAPE_FRAME, "Stage Tape Frame", "Stage"),
    ] {
        register_bridge_control(
            registry,
            section,
            ComponentDescriptor::new("select")
                .id(id)
                .label(label)
                .auto_observe(true)
                .controlled_keys(["value"])
                .state_fn(move || {
                    let mut map = base_state(id);
                    map.insert(
                        "value".into(),
                        untracked(|| store.viewport_tape_frame.try_get())
                            .flatten()
                            .map_or(Value::Null, |n| json!(n)),
                    );
                    map
                })
                .action_with_context("setValue", move |ctx, args| {
                    let next = match args.first() {
                        Some(Value::Number(n)) => {
                            match n.as_u64().and_then(|v| usize::try_from(v).ok()) {
                                Some(index) => Some(index),
                                None => return ActionOutcome::Error("Invalid Tape frame".into()),
                            }
                        }
                        Some(Value::String(s)) if !s.trim().is_empty() => {
                            match s.trim().parse::<usize>() {
                                Ok(v) => Some(v),
                                Err(_) => {
                                    return ActionOutcome::Error(format!(
                                        "invalid tape frame `{s}`"
                                    ));
                                }
                            }
                        }
                        Some(Value::Null) => None,
                        _ => {
                            return ActionOutcome::Error(
                                "expected tape frame index or null".into(),
                            );
                        }
                    };
                    if let Some(index) = next
                        && !untracked(|| store.visible_agent())
                            .is_some_and(|i| i.snap.tape_frames.iter().any(|f| f.index == index))
                    {
                        return ActionOutcome::Error("Frame is outside the active Tape".into());
                    }
                    let prev = untracked(|| store.viewport_tape_frame.try_get()).flatten();
                    store.viewport_tape_frame.set(next);
                    if next.is_some() {
                        store.stage_tab.set(StageTab::Tape);
                    }
                    emit_change_if_diff(
                        ctx,
                        "value",
                        prev.map_or(Value::Null, |n| json!(n)),
                        next.map_or(Value::Null, |n| json!(n)),
                    );
                    ActionOutcome::Ok
                }),
        );
    }

    register_bridge_control(
        registry,
        "Viewport",
        ComponentDescriptor::new("input")
            .id(ids::VIEWPORT_COMPOSER_DRAFT)
            .label("Viewport Composer Draft")
            .auto_observe(true)
            .controlled_keys(["value"])
            .state_fn(move || {
                let mut map = base_state(ids::VIEWPORT_COMPOSER_DRAFT);
                map.insert(
                    "value".to_string(),
                    Value::String(untracked(|| store.draft.try_get()).unwrap_or_default()),
                );
                map
            })
            .action_with_context("setValue", move |ctx, args| {
                let Some(next) = args.first().and_then(Value::as_str) else {
                    return ActionOutcome::Error("expected string".to_string());
                };
                let prev = untracked(|| store.draft.try_get()).unwrap_or_default();
                store.draft.set(next.to_string());
                emit_change_if_diff(ctx, "value", json!(prev), json!(next));
                ActionOutcome::Ok
            })
            .action_with_context("clear", move |ctx, _| {
                let prev = untracked(|| store.draft.try_get()).unwrap_or_default();
                store.draft.set(String::new());
                emit_change_if_diff(ctx, "value", json!(prev), json!(""));
                ActionOutcome::Ok
            }),
    );

    register_bridge_control(
        registry,
        "Viewport",
        ComponentDescriptor::new("status")
            .id(ids::VIEWPORT_NOTICE)
            .label("Viewport Notice")
            .auto_observe(true)
            .controlled_keys(["value"])
            .state_fn(move || {
                let mut map = base_state(ids::VIEWPORT_NOTICE);
                let msg = untracked(|| store.viewport_notice.try_get())
                    .flatten()
                    .unwrap_or_default();
                map.insert("value".into(), Value::String(msg));
                map
            })
            .action_with_context("setValue", move |ctx, args| {
                // A presentation hint has no authority to read, replace or
                // acknowledge the outcome of an operation.
                let message = match args.first() {
                    Some(Value::String(s)) => s.as_str(),
                    Some(Value::Object(obj))
                        if obj.len() == 1 && obj.get("message").is_some_and(Value::is_string) =>
                    {
                        obj["message"].as_str().unwrap_or_default()
                    }
                    _ => {
                        return ActionOutcome::Error(
                            "Expected notice text without outcome fields".into(),
                        );
                    }
                };
                if message.chars().any(char::is_control) || message.chars().count() > 256 {
                    return ActionOutcome::Error(
                        "Expected a single-line notice up to 256 characters".into(),
                    );
                }
                let prev = untracked(|| store.viewport_notice.try_get())
                    .flatten()
                    .unwrap_or_default();
                let next_val = message.trim().to_owned();
                store
                    .viewport_notice
                    .set((!next_val.is_empty()).then(|| next_val.clone()));
                emit_change_if_diff(ctx, "value", json!(prev), json!(next_val));
                ActionOutcome::Ok
            }),
    );
}
