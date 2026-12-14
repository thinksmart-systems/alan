use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, OffPageDescriptor};
use nsh_ui_sdk::{
    AgentScope, ButtonParts, ButtonPartsConfig, DisclosureParts, DisclosurePartsConfig, InputParts,
    InputPartsConfig, RovingActivation, RovingFocus, RovingFocusOptions, RovingItemOptions,
    RovingOrientation, SelectParts, SelectPartsConfig, use_button_parts, use_disclosure_parts,
    use_input_parts, use_part, use_revealed_scope_unit, use_select_parts, with_agent_scope,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::cli_bridge::ProjectRecordDto;
use crate::components::*;
use crate::discovery::Candidate;
use crate::state::{Instance, Store};

pub const SIDEBAR_W: f32 = 248.0;
const ROW_H: f32 = 28.0;
const AGENT_INDENT: f32 = 22.0;

/// Shared status word for an attached instance.
fn instance_status(inst: &Instance) -> &'static str {
    status_word(&inst.state_text())
}

/// Shared status word for a bound project (`missing` when its folder is gone).
fn project_status(store: Store, project: &ProjectRecordDto) -> &'static str {
    if store.is_starting_project(&project.canonical_root_path) {
        return "starting";
    }
    if let Some(inst) = store.instance_for_project(project) {
        return instance_status(&inst);
    }
    if !project.path_exists() {
        return "missing";
    }
    if project.counts.paused_error > 0 {
        "error"
    } else {
        "idle"
    }
}

fn status_color(word: &str) -> Hsla {
    if word == "missing" {
        ink::danger()
    } else {
        status_led(word)
    }
}

fn project_is_active(store: Store, pk: &str) -> bool {
    store.is_project_row_active(pk)
}

fn unbound_tty_instances(store: Store) -> Vec<Instance> {
    let bound_dirs: Vec<_> = store
        .projects
        .with(|list| list.iter().map(|p| p.canonical_root_path.clone()).collect());
    store.instances.with(|list| {
        let mut represented = std::collections::HashSet::new();
        for dir in &bound_dirs {
            if let Some(primary) = crate::state::primary_instance_for_dir(list, dir) {
                represented.insert(primary.key().to_string());
            }
        }
        list.iter()
            .filter(|inst| !inst.ephemeral && inst.is_tty() && !represented.contains(inst.key()))
            .cloned()
            .collect()
    })
}

fn unbound_instance_selected(store: Store, k: &str) -> bool {
    store.focus.get().as_deref() == Some(k)
}

fn workstream_form_off_page() -> Vec<OffPageDescriptor> {
    vec![
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_NAME)
            .label("Workstream Name")
            .section("Sidebar")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_SCOPE)
            .label("Workstream Scope")
            .section("Sidebar")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("select")
            .id(ids::RACK_WORKSTREAM_ISOLATION)
            .label("Workstream Isolation")
            .section("Sidebar")
            .reveal_by(ids::RACK_BAY_OPEN, true)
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
            .section("Sidebar")
            .reveal_by(ids::RACK_BAY_OPEN, true)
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

/// Registers sidebar semantic parts and the `use_revealed_scope_unit` scopes for the active
/// project's agent list and the inline `New workstream` form.
pub(crate) fn register_rack_controls(store: Store) {
    let _ = use_button_parts(
        ButtonPartsConfig::new(ids::RACK_SCRATCHPAD, "New Quick Chat", move || {
            store.open_scratchpad();
            Ok(())
        })
        .section("Sidebar"),
    );

    let _ = use_button_parts(
        ButtonPartsConfig::new(ids::RACK_OPEN_PROJECT, "Open Project Folder", move || {
            store.pick_project();
            Ok(())
        })
        .section("Sidebar"),
    );

    let mut bay_off_page = vec![
        OffPageDescriptor::new("disclosure")
            .id(ids::RACK_WORKSTREAM_FORM_OPEN)
            .label("New Workstream Form")
            .section("Sidebar")
            .reveals(true)
            .actions(["setOpen"]),
    ];
    bay_off_page.extend(workstream_form_off_page());

    let _ = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::RACK_BAY_OPEN,
            "Project Agents",
            move || untracked(|| store.rack_bay_open.try_get()).unwrap_or(false),
            move |open| {
                if open {
                    store.open_rack_bay();
                } else {
                    store.close_rack_bay();
                }
                Ok(())
            },
        )
        .section("Sidebar")
        .reveals(true)
        .off_page(bay_off_page),
    );

    use_revealed_scope_unit(
        move || store.rack_bay_open.get(),
        move || {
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
                .section("Sidebar")
                .reveal_by(ids::RACK_BAY_OPEN, true)
                .reveals(true)
                .off_page(workstream_form_off_page()),
            );

            use_revealed_scope_unit(
                move || store.workstream_form_open.get(),
                move || {
                    with_agent_scope(
                        AgentScope::new().reveal_by(ids::RACK_BAY_OPEN, true),
                        move || {
                            let _ = use_input_parts(
                                InputPartsConfig::new(
                                    ids::RACK_WORKSTREAM_NAME,
                                    "Workstream Name",
                                    move || {
                                        untracked(|| store.workstream_name.try_get())
                                            .unwrap_or_default()
                                    },
                                    move |next| {
                                        store.workstream_name.set(next.to_string());
                                        Ok(())
                                    },
                                )
                                .section("Sidebar")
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
                                    move || {
                                        untracked(|| store.workstream_scope.try_get())
                                            .unwrap_or_default()
                                    },
                                    move |next| {
                                        store.workstream_scope.set(next.to_string());
                                        Ok(())
                                    },
                                )
                                .section("Sidebar")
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
                                            "shared-queue" | "shared_queue" | "shared" => {
                                                "shared-queue"
                                            }
                                            "worktree" | "cow" | "isolated" | "isolated-cow" => {
                                                "worktree"
                                            }
                                            _ => {
                                                return Err(format!(
                                                    "unknown workstream isolation `{raw}`"
                                                ));
                                            }
                                        };
                                        store.workstream_write_mode.set(next);
                                        Ok(())
                                    },
                                )
                                .section("Sidebar")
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
                                .section("Sidebar")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                                .confirm("Create a new Alan workstream?")
                                .on_ui_press(move || submit_workstream_from_store(store)),
                            );
                        },
                    );
                },
            );
        },
    );
}

/// Base sidebar row: 28px, rounded, selection and hover backgrounds.
fn sidebar_row(selected: impl Fn() -> bool + 'static) -> View {
    row()
        .w_full()
        .h(px(ROW_H))
        .flex_shrink_0()
        .px(px(8.0))
        .gap(px(8.0))
        .rounded(px(R_SM))
        .cursor_pointer()
        .bg(move || {
            if selected() {
                ink::select()
            } else {
                ink::clear()
            }
        })
        .hover(|s| s.bg(ink::hover()))
}

fn row_label(value: impl IntoReactive<SharedString>, strong: bool) -> Text {
    text(value)
        .text_size(px(ts::BODY))
        .font_weight(if strong {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(ink::text())
        .truncate()
        .flex_1()
        .min_w(px(0.0))
}

fn group_header(label: &'static str) -> View {
    row()
        .h(px(28.0))
        .px(px(8.0))
        .pt(px(8.0))
        .child(group_label(label))
        .child(view().flex_1())
}

fn icon_button(glyph: &'static str) -> View {
    view()
        .w(px(22.0))
        .h(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(R_SM))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .child(
            text(glyph)
                .text_size(px(ts::TITLE))
                .text_color(ink::muted()),
        )
}

fn open_project_button(store: Store) -> View {
    let btn = icon_button("+");
    if let Some(parts) = use_part::<ButtonParts>(ids::RACK_OPEN_PROJECT) {
        parts.bind_trigger(btn)
    } else {
        btn.on_press(move || store.pick_project())
    }
}

fn project_row(
    store: Store,
    item: ReadSignal<ProjectRecordDto>,
    index: ReadSignal<usize>,
    roving: RovingFocus,
) -> View {
    let pk = item.get().project_key.clone();
    let select_pk = pk.clone();
    let active_pk = pk.clone();
    let chevron_pk = pk.clone();
    let remove_pk = pk.clone();
    let remove_name = item.get().display_name();
    let status = move || project_status(store, &item.get());
    let needs_you = move || {
        store
            .instance_for_project(&item.get())
            .map(|i| i.snap.requests.len())
            .unwrap_or(0)
    };
    let unread = move || item.get().unread_inbox_count;
    let is_active = {
        let pk = active_pk.clone();
        move || project_is_active(store, &pk)
    };
    let is_active_rc = std::rc::Rc::new(is_active);
    let active_for_row = is_active_rc.clone();
    let active_for_chevron = is_active_rc.clone();
    let active_for_remove = is_active_rc.clone();

    let chevron = text(move || {
        if active_for_chevron() && store.rack_bay_open.get() {
            "▾"
        } else {
            "▸"
        }
    })
    .text_size(px(ts::CAPTION))
    .text_color(ink::faint())
    .w(px(10.0));
    let _ = chevron_pk;

    let remove = view().child(when(
        move || active_for_remove(),
        move || {
            let pk = remove_pk.clone();
            let name = remove_name.clone();
            view()
                .w(px(18.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || store.unbind_project(pk.clone(), name.clone()))
                .child(caption("✕"))
        },
    ));

    let shortcut = move || {
        let n = index.get() + 1;
        if n <= 9 {
            format!("⌘{n}")
        } else {
            String::new()
        }
    };

    let row_view = sidebar_row(move || active_for_row())
        .on_press(move || store.select_project_from_rack(&select_pk))
        .child(chevron)
        .child(status_dot(8.0, move || status_color(status())))
        .child(row_label(move || item.get().display_name(), true))
        .child(when(
            move || needs_you() > 0,
            move || badge(move || needs_you().to_string()),
        ))
        .child(when(
            move || unread() > 0,
            move || count_badge(move || unread().to_string()),
        ))
        .child(when(
            move || status() == "missing",
            || caption("missing").text_color(ink::danger()),
        ))
        .child(remove)
        .child(when(
            move || !is_active_rc() && index.get() < 9,
            move || caption(shortcut),
        ));

    let act_pk = pk.clone();
    let cur_pk = pk.clone();
    let member = roving.register(
        format!("proj:{pk}"),
        element_ref(),
        RovingItemOptions::new()
            .current(move || project_is_active(store, &cur_pk))
            .on_activate(move || store.select_project_from_rack(&act_pk)),
    );
    let row_view = member.bind(row_view);

    let agents_pk = pk.clone();
    column().gap(px(0.0)).child(row_view).child(when(
        move || project_is_active(store, &agents_pk) && store.rack_bay_open.get(),
        move || agent_list(store),
    ))
}

fn agent_list(store: Store) -> View {
    let form_parts = use_part::<DisclosureParts>(ids::RACK_WORKSTREAM_FORM_OPEN);
    let new_ws_row = {
        let v = sidebar_row(move || store.workstream_form_open.get())
            .h(px(26.0))
            .pl(px(AGENT_INDENT))
            .child(
                text("+")
                    .text_size(px(ts::BODY))
                    .text_color(ink::faint())
                    .w(px(12.0)),
            )
            .child(
                text("New workstream")
                    .text_size(px(ts::SMALL))
                    .text_color(ink::faint()),
            );
        if let Some(p) = &form_parts {
            p.bind_trigger(v, "New workstream")
        } else {
            v.on_press(move || store.workstream_form_open.update(|o| *o = !*o))
        }
    };
    column().gap(px(0.0)).pb(px(4.0)).child(when(
        move || {
            store
                .focused_project()
                .is_some_and(|p| project_is_active(store, &p.project_key))
        },
        move || {
            column().gap(px(0.0)).child(new_ws_row.clone()).child(when(
                move || store.workstream_form_open.get(),
                move || workstream_creation_form(store),
            ))
        },
    ))
}

fn form_input(
    placeholder: &'static str,
    value: Signal<String>,
    parts: Option<InputParts>,
    on_submit: impl Fn() + 'static,
    on_escape: impl Fn() + 'static,
) -> View {
    let mut inp = input()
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

fn workstream_creation_form(store: Store) -> View {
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
        .ml(px(AGENT_INDENT))
        .mr(px(4.0))
        .my(px(4.0))
        .p(px(8.0))
        .gap(px(8.0))
        .rounded(px(R_SM + 2.0))
        .bg(ink::well())
        .child(form_input(
            "Name, e.g. api-refactor",
            store.workstream_name,
            ws_name_parts,
            submit_ws,
            close_form,
        ))
        .child(form_input(
            "Goal",
            store.workstream_scope,
            ws_scope_parts,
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
    if let Some(open) = &ws_form_parts {
        open.bind_content(form_view)
    } else {
        form_view
    }
}

fn terminal_rows(store: Store, roving: RovingFocus) -> View {
    let attached = each(
        move || unbound_tty_instances(store),
        |i: &Instance| i.key().to_string(),
        move |item, _| {
            let key = item.get().key().to_string();
            let click_key = key.clone();
            let sel_key = key.clone();
            let act_key = key.clone();
            let cur_key = key.clone();
            let agents_key = key.clone();
            let v = sidebar_row(move || unbound_instance_selected(store, &sel_key))
                .on_press(move || {
                    if unbound_instance_selected(store, &click_key) {
                        store.toggle_rack_bay();
                    } else {
                        store.select_instance(&click_key);
                        store.open_rack_bay();
                    }
                })
                .child(view().w(px(10.0)))
                .child(status_dot(8.0, move || {
                    status_color(instance_status(&item.get()))
                }))
                .child(row_label(move || item.get().label(), true))
                .child(when(
                    move || !item.get().snap.requests.is_empty(),
                    move || badge(move || item.get().snap.requests.len().to_string()),
                ));
            let member = roving.register(
                format!("tty:{key}"),
                element_ref(),
                RovingItemOptions::new()
                    .current(move || unbound_instance_selected(store, &cur_key))
                    .on_activate(move || store.select_instance(&act_key)),
            );
            column().gap(px(0.0)).child(member.bind(v)).child(when(
                move || unbound_instance_selected(store, &agents_key) && store.rack_bay_open.get(),
                move || agent_list(store),
            ))
        },
    );
    let discovered = each(
        move || store.candidates.get(),
        |c: &Candidate| c.status.boot_id.clone(),
        move |c, _| {
            let candidate = c.get();
            let attach_target = candidate.clone();
            sidebar_row(|| false)
                .on_press(move || store.attach(attach_target.clone()))
                .child(view().w(px(10.0)))
                .child(status_dot(8.0, ink::faint))
                .child(row_label(format!("alan · {}", candidate.short_id()), false))
                .child(
                    text("Attach")
                        .text_size(px(ts::SMALL))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink::accent()),
                )
        },
    );
    column()
        .gap(px(0.0))
        .child(group_header("Terminal sessions"))
        .child(attached)
        .child(discovered)
}

fn quick_chat_row(store: Store) -> View {
    let focused = move || store.focused().is_some_and(|i| i.is_scratchpad());
    let dot_color = move || {
        store.instances.with(|list| {
            list.iter()
                .find(|inst| inst.is_scratchpad())
                .map_or_else(ink::faint, |inst| status_color(instance_status(inst)))
        })
    };
    let v = sidebar_row(focused)
        .child(status_dot(8.0, dot_color))
        .child(row_label("Quick Chat", false))
        .child(caption("ephemeral"));
    if let Some(parts) = use_part::<ButtonParts>(ids::RACK_SCRATCHPAD) {
        parts.bind_trigger(v)
    } else {
        v.on_press(move || store.open_scratchpad())
    }
}

fn settings_row(store: Store) -> View {
    sidebar_row(move || store.settings_open.get())
        .on_press(move || {
            if store.settings_open.get_untracked() {
                store.settings_open.set(false);
            } else {
                store.open_settings();
            }
        })
        .child(row_label("Settings", false))
        .child(kbd("⌘,"))
}

/// The left sidebar.
pub fn render_sidebar(store: Store) -> View {
    let roving = RovingFocus::new(
        RovingFocusOptions::new()
            .orientation(RovingOrientation::Vertical)
            .looping(true)
            .activation(RovingActivation::Manual),
    );
    let roving_projects = roving.clone();
    let roving_tty = roving.clone();
    let has_terminals =
        move || !unbound_tty_instances(store).is_empty() || !store.candidates.with(Vec::is_empty);

    let projects = column()
        .gap(px(1.0))
        .child(
            group_header("Projects")
                .pr(px(4.0))
                .child(open_project_button(store)),
        )
        .child(when(
            move || store.projects.with(Vec::is_empty),
            move || {
                column()
                    .px(px(8.0))
                    .py(px(4.0))
                    .gap(px(8.0))
                    .child(caption("No projects yet."))
                    .child(
                        if let Some(parts) = use_part::<ButtonParts>(ids::RACK_OPEN_PROJECT) {
                            parts.bind_trigger(button_sized_view(
                                "Open Project…",
                                Tone::Plain,
                                BtnSize::Xs,
                            ))
                        } else {
                            button_sized("Open Project…", Tone::Plain, BtnSize::Xs, move || {
                                store.pick_project()
                            })
                        },
                    )
            },
        ))
        .child(each(
            move || store.projects.get(),
            |p: &ProjectRecordDto| p.project_key.clone(),
            move |item, index| project_row(store, item, index, roving_projects.clone()),
        ))
        .child(when(has_terminals, move || {
            terminal_rows(store, roving_tty.clone())
        }));

    column()
        .w(px(SIDEBAR_W))
        .h_full()
        .flex_shrink_0()
        .gap(px(0.0))
        .bg(ink::sidebar())
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(view().px(px(8.0)).pb(px(8.0)).child(projects)),
        )
        .child(divider_h())
        .child(
            column()
                .gap(px(1.0))
                .p(px(8.0))
                .child(quick_chat_row(store))
                .child(settings_row(store)),
        )
}
