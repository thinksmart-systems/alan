//! Named workstream creation, shared by Quick Open and trusted automation.
use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, OffPageDescriptor};
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, DisclosureParts, DisclosurePartsConfig, InputParts,
    InputPartsConfig, SelectParts, SelectPartsConfig, use_button_parts, use_disclosure_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_select_parts,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::Store;

fn workstream_form_off_page() -> Vec<OffPageDescriptor> {
    vec![
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_NAME)
            .label("Workstream Name")
            .section("Workstream")
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_SCOPE)
            .label("Workstream Scope")
            .section("Workstream")
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("select")
            .id(ids::RACK_WORKSTREAM_ISOLATION)
            .label("Workstream Isolation")
            .section("Workstream")
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .closed(true)
            .items(vec![
                AgentItem::new("read-only", "Read-Only"),
                AgentItem::new("shared-queue", "Shared"),
                AgentItem::new("worktree", "Isolated (CoW)"),
            ])
            .actions(["setValue"]),
        OffPageDescriptor::new("button")
            .id(ids::RACK_WORKSTREAM_CREATE)
            .label("Create Workstream")
            .section("Workstream")
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .confirm("Create a new Alan workstream?")
            .actions(["press"]),
    ]
}

fn submit_workstream_from_store(store: Store) -> Result<(), String> {
    if store.cli_busy.get_untracked() {
        return Ok(());
    }
    let Some(p) = store.focused_project() else {
        return Err("no focused project".to_string());
    };
    let name = store.workstream_name.get_untracked();
    let scope = store.workstream_scope.get_untracked();
    if name.trim().is_empty() || scope.trim().is_empty() {
        store
            .toast
            .set(Some(("Enter workstream name and scope".into(), false)));
        return Err("workstream name and scope are required".to_string());
    }
    let submitted_name = name.clone();
    let submitted_scope = scope.clone();
    store.create_workstream(
        p.canonical_root_path,
        name,
        scope,
        store.workstream_persistence.get_untracked().to_string(),
        store.workstream_write_mode.get_untracked().to_string(),
        move || {
            if store.workstream_name.get_untracked() == submitted_name {
                store.workstream_name.set(String::new());
            }
            if store.workstream_scope.get_untracked() == submitted_scope {
                store.workstream_scope.set(String::new());
            }
        },
    );
    Ok(())
}

pub(crate) fn register_controls(store: Store) {
    let _ = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::RACK_WORKSTREAM_FORM_OPEN,
            "New Workstream Form",
            move || untracked(|| store.workstream_form_open.try_get()).unwrap_or(false),
            move |open| {
                store.workstream_form_open.set(open);
                Ok(())
            },
        )
        .section("Workstream")
        .reveals(true)
        .off_page(workstream_form_off_page()),
    );

    use_revealed_scope_unit(
        move || store.workstream_form_open.get(),
        move || {
            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::RACK_WORKSTREAM_NAME,
                    "Workstream Name",
                    move || untracked(|| store.workstream_name.try_get()).unwrap_or_default(),
                    move |next| {
                        store.workstream_name.set(next.to_string());
                        Ok(())
                    },
                )
                .section("Workstream")
                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                .on_clear(move || {
                    store.workstream_name.set(String::new());
                    Ok(())
                }),
            );

            let _ = use_input_parts(
                InputPartsConfig::new(
                    ids::RACK_WORKSTREAM_SCOPE,
                    "Workstream Scope",
                    move || untracked(|| store.workstream_scope.try_get()).unwrap_or_default(),
                    move |next| {
                        store.workstream_scope.set(next.to_string());
                        Ok(())
                    },
                )
                .section("Workstream")
                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                .on_clear(move || {
                    store.workstream_scope.set(String::new());
                    Ok(())
                }),
            );

            let _ = use_select_parts(
                SelectPartsConfig::new(
                    ids::RACK_WORKSTREAM_ISOLATION,
                    "Workstream Isolation",
                    vec![
                        AgentItem::new("read-only", "Read-Only"),
                        AgentItem::new("shared-queue", "Shared"),
                        AgentItem::new("worktree", "Isolated (CoW)"),
                    ],
                    move || {
                        Some(
                            untracked(|| store.workstream_write_mode.try_get())
                                .unwrap_or("read-only")
                                .to_string(),
                        )
                    },
                    move |raw| {
                        let next = match raw.trim().to_ascii_lowercase().as_str() {
                            "read-only" | "read_only" | "ro" => "read-only",
                            "shared-queue" | "shared_queue" | "shared" => "shared-queue",
                            "worktree" | "cow" | "isolated" | "isolated-cow" => "worktree",
                            _ => {
                                return Err(format!("unknown workstream isolation `{raw}`"));
                            }
                        };
                        store.workstream_write_mode.set(next);
                        Ok(())
                    },
                )
                .section("Workstream")
                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true),
            );

            let _ = use_button_parts(
                                ButtonPartsConfig::with_args(
                                    ids::RACK_WORKSTREAM_CREATE,
                                    "Create Workstream",
                                    move |_ctx, args| {
                                        let Some(Value::Object(obj)) = args.first() else {
                                            return ActionOutcome::Error(
                                                "confirmed workstream creation requires `{ project_key, name, scope, persistence, write_mode }`"
                                                    .into(),
                                            );
                                        };
                                        let non_empty = |k: &str| {
                                            obj.get(k)
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                        };
                                        let Some(project_key) = non_empty("project_key") else {
                                            return ActionOutcome::Error(
                                                "workstream `project_key` is required".into(),
                                            );
                                        };
                                        let Some(name) = non_empty("name") else {
                                            return ActionOutcome::Error(
                                                "workstream `name` is required".into(),
                                            );
                                        };
                                        let Some(scope) = non_empty("scope") else {
                                            return ActionOutcome::Error(
                                                "workstream `scope` is required".into(),
                                            );
                                        };
                                        let persistence = match non_empty("persistence") {
                                            Some(p @ ("persistent" | "ephemeral")) => p,
                                            _ => {
                                                return ActionOutcome::Error(
                                                    "workstream `persistence` must be `persistent` or `ephemeral`"
                                                        .into(),
                                                );
                                            }
                                        };
                                        let write_mode = match non_empty("write_mode") {
                                            Some(
                                                w @ ("read-only" | "shared-queue" | "worktree"),
                                            ) => w,
                                            _ => {
                                                return ActionOutcome::Error(
                                                    "workstream `write_mode` must be `read-only`, `shared-queue`, or `worktree`"
                                                        .into(),
                                                );
                                            }
                                        };
                                        let Some(project) = untracked(|| {
                                            store.projects.with(|list| {
                                                list.iter()
                                                    .find(|p| p.project_key == project_key)
                                                    .cloned()
                                            })
                                        }) else {
                                            return ActionOutcome::Error(format!(
                                                "project `{project_key}` not found"
                                            ));
                                        };
                                        store.create_workstream(
                                            project.canonical_root_path,
                                            name.to_string(),
                                            scope.to_string(),
                                            persistence.to_string(),
                                            write_mode.to_string(),
                                            || {},
                                        );
                                        ActionOutcome::Ok
                                    },
                                )
                                .section("Workstream")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                                .confirm("Create a new Alan workstream?")
                                .on_ui_press(move || submit_workstream_from_store(store)),
                            );
        },
    );
}

fn form_input(
    placeholder: &'static str,
    value: Signal<String>,
    parts: Option<InputParts>,
    auto_focus: bool,
    on_submit: impl Fn() + 'static,
    on_escape: impl Fn() + 'static,
) -> View {
    let mut inp = input()
        .auto_focus(auto_focus)
        .w_full()
        .text_size(px(ts::SMALL))
        .text_color(ink::text())
        .placeholder(placeholder)
        .placeholder_color(ink::faint())
        .caret_color(ink::accent())
        .value(move || value.get())
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                on_escape();
            }
        })
        .on_submit(move |_: &str| on_submit());
    inp = if let Some(p) = parts {
        p.bind_text_input(inp)
    } else {
        inp.on_change(move |v: &str| value.set(v.to_string()))
    };
    view()
        .w_full()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::card())
        .flex()
        .items_center()
        .child(inp)
}

pub(crate) fn render(store: Store) -> View {
    let ws_form_parts = use_part::<DisclosureParts>(ids::RACK_WORKSTREAM_FORM_OPEN);
    let ws_name_parts = use_part::<InputParts>(ids::RACK_WORKSTREAM_NAME);
    let ws_scope_parts = use_part::<InputParts>(ids::RACK_WORKSTREAM_SCOPE);
    let ws_iso_parts = use_part::<SelectParts>(ids::RACK_WORKSTREAM_ISOLATION);
    let ws_create_parts = use_part::<ButtonParts>(ids::RACK_WORKSTREAM_CREATE);

    let submit_ws = move || {
        let _ = submit_workstream_from_store(store);
    };
    let close_form = move || store.workstream_form_open.set(false);

    let persist_bar = segmented_bar()
        .child(segment(
            "Persistent",
            move || store.workstream_persistence.get() == "persistent",
            move || store.workstream_persistence.set("persistent"),
        ))
        .child(segment(
            "One-off",
            move || store.workstream_persistence.get() == "one-off",
            move || store.workstream_persistence.set("one-off"),
        ));

    let iso_option = |label: &'static str, wire: &'static str| -> View {
        let active = move || store.workstream_write_mode.get() == wire;
        if let Some(iso) = &ws_iso_parts {
            iso.bind_option(segment_view(label, active), wire, label)
        } else {
            segment(label, active, move || store.workstream_write_mode.set(wire))
        }
    };
    let mut isolation_bar = segmented_bar()
        .child(iso_option("Read-only", "read-only"))
        .child(iso_option("Shared", "shared-queue"))
        .child(iso_option("CoW", "worktree"));
    if let Some(iso) = &ws_iso_parts {
        isolation_bar = iso.bind_group(isolation_bar);
    }

    let create_btn = if let Some(btn) = &ws_create_parts {
        btn.bind_trigger(button_sized_view("Create", Tone::Primary, BtnSize::Xs))
    } else {
        button_sized("Create", Tone::Primary, BtnSize::Xs, submit_ws)
    };

    let form_view = column()
        .w(px(400.))
        .p(px(16.))
        .gap(px(8.0))
        .rounded(px(R_SM + 2.0))
        .bg(ink::card())
        .child(title(move || {
            store
                .focused_project()
                .map(|p| format!("New workstream · {}", p.display_name()))
                .unwrap_or_else(|| "Choose a project first".into())
        }))
        .child(form_input(
            "Name, e.g. api-refactor",
            store.workstream_name,
            ws_name_parts,
            true,
            submit_ws,
            close_form,
        ))
        .child(form_input(
            "Goal",
            store.workstream_scope,
            ws_scope_parts,
            false,
            submit_ws,
            close_form,
        ))
        .child(persist_bar)
        .child(isolation_bar)
        .child(
            row()
                .child(view().flex_1())
                .child(button_sized("Cancel", Tone::Quiet, BtnSize::Xs, close_form))
                .child(create_btn),
        );
    let content = if let Some(open) = &ws_form_parts {
        open.bind_content(form_view)
    } else {
        form_view
    };
    crate::centered_layer(crate::backdrop_view().on_press(close_form), content)
}
