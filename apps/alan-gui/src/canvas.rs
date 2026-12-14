//! Main pane: the cross-project Activity home, the Root-First conversation
//! stage (collapsed action summaries, subagent rows, honest Handoff Receipts)
//! and the keyboard-first Composer.

use std::path::{Path, PathBuf};

use nsh_base::{MarkdownOptions, text_view};
use nsh_core::element::input;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::ActionOutcome;
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, InputParts, InputPartsConfig, PopoverPartsConfig,
    SortDirection, TableParts, TablePartsConfig, TableRowMeta, use_button_parts, use_input_parts,
    use_part, use_popover_parts, use_table_parts,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::avatar::{self, AvatarRole};
use crate::cli_bridge::ProjectRecordDto;
use crate::cli_bridge::WorkstreamDto;
use crate::components::*;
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

const READING: f32 = 760.0;
const HOME_WIDTH: f32 = 1040.0;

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

    let _ = use_button_parts(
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

    let _ = use_button_parts(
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

    let _ = use_button_parts(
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

    let _ = use_button_parts(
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

    let _ = use_button_parts(
        ButtonPartsConfig::new(ids::STAGE_OPEN_EDITOR, "Open in Editor", move || {
            store.open_in_editor();
            Ok(())
        })
        .section("Stage"),
    );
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
        .child(when(move || !has_target(), move || activity_home(store)))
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

/// Centered reading column (`max_w 760px`).
pub fn reading(child: impl IntoElement) -> View {
    reading_width(READING, child)
}

fn reading_width(max: f32, child: impl IntoElement) -> View {
    view()
        .flex()
        .flex_row()
        .justify_center()
        .px(px(24.0))
        .child(view().flex_1().max_w(px(max)).min_w(px(0.0)).child(child))
}

/// Where an Activity row leads when activated.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ActivityTarget {
    Project(String),
    Instance(String),
}

/// One project or attached session on the Activity home.
#[derive(Clone, Debug, PartialEq)]
struct ActivityRow {
    target: ActivityTarget,
    name: String,
    detail: String,
    status: &'static str,
    activity: String,
    needs_you: usize,
    tokens: Option<u64>,
    cost: Option<f64>,
}

fn latest_activity(i: &Instance) -> String {
    if let Some(step) = i
        .snap
        .plan
        .iter()
        .find(|s| s.status == "in_progress" || s.status == "running")
    {
        return preview(&step.content, 96);
    }
    if let Some(req) = i.snap.requests.first() {
        return preview(&req.title, 96);
    }
    if i.snap.activity == Activity::Running {
        if !i.live.is_empty() {
            return preview(&i.live, 96);
        }
        return "Working".into();
    }
    i.snap
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .map(|m| preview(&m.text, 96))
        .unwrap_or_else(|| "No messages yet".into())
}

fn instance_row(i: &Instance, target: ActivityTarget, name: String, detail: String) -> ActivityRow {
    let status = status_word(&i.state_text());
    ActivityRow {
        target,
        name,
        detail,
        status,
        activity: latest_activity(i),
        needs_you: i.snap.requests.len(),
        tokens: i.snap.usage.as_ref().map(|u| u.session_tokens),
        cost: i.snap.usage.as_ref().and_then(|u| u.session_cost_usd),
    }
}

fn build_activity_rows(
    projects: &[ProjectRecordDto],
    instances: &[Instance],
    is_starting: impl Fn(&Path) -> bool,
) -> Vec<ActivityRow> {
    let mut rows = Vec::new();
    let mut represented = std::collections::HashSet::new();
    for p in projects {
        let inst = crate::state::primary_instance_for_dir(instances, &p.canonical_root_path);
        let detail = p.canonical_root_path.display().to_string();
        let target = ActivityTarget::Project(p.project_key.clone());
        if let Some(i) = inst {
            represented.insert(i.key());
            rows.push(instance_row(i, target, p.display_name(), detail));
            continue;
        }
        let streams = p.streams.iter().filter(|s| s.state != "archived").count();
        let (status, activity) = if instances
            .iter()
            .any(|i| i.belongs_to(&p.canonical_root_path))
        {
            ("multiple", "Choose an instance".to_string())
        } else if is_starting(&p.canonical_root_path) {
            ("starting", "Starting session".to_string())
        } else if !p.path_exists() {
            ("error", "Folder no longer exists".to_string())
        } else if p.unread_inbox_count > 0 {
            (
                "idle",
                format!("{} unread inbox updates", p.unread_inbox_count),
            )
        } else if streams > 0 {
            (
                "idle",
                format!(
                    "{streams} workstream{}",
                    if streams == 1 { "" } else { "s" }
                ),
            )
        } else {
            ("idle", "Not started".to_string())
        };
        rows.push(ActivityRow {
            target,
            name: p.display_name(),
            detail,
            status,
            activity,
            needs_you: 0,
            tokens: None,
            cost: None,
        });
    }
    for i in instances {
        if represented.contains(i.key()) {
            continue;
        }
        let (name, detail) = if i.is_scratchpad() {
            ("Quick Chat".to_string(), "ephemeral".to_string())
        } else {
            (
                i.label(),
                i.project_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "terminal session".into()),
            )
        };
        rows.push(instance_row(
            i,
            ActivityTarget::Instance(i.key().to_string()),
            name,
            detail,
        ));
    }
    rows
}

fn activity_rows(store: Store) -> Vec<ActivityRow> {
    let projects = store.projects.get();
    let instances = store.instances.get();
    build_activity_rows(&projects, &instances, |dir| store.is_starting_project(dir))
}

const COL_STATUS: f32 = 92.0;
const COL_NEEDS: f32 = 76.0;
const COL_TOKENS: f32 = 72.0;
const COL_COST: f32 = 64.0;

fn activity_row_id(target: &ActivityTarget) -> String {
    match target {
        ActivityTarget::Project(pk) => format!("project:{pk}"),
        ActivityTarget::Instance(k) => format!("instance:{k}"),
    }
}

fn sort_activity_rows(
    mut rows: Vec<ActivityRow>,
    sort: Option<(&str, SortDirection)>,
) -> Vec<ActivityRow> {
    let Some((col, dir)) = sort else {
        return rows;
    };
    rows.sort_by(|a, b| {
        let ord = match col {
            "project" => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            "status" => a.status.cmp(b.status),
            "activity" => a
                .activity
                .to_ascii_lowercase()
                .cmp(&b.activity.to_ascii_lowercase()),
            "needs_you" => a.needs_you.cmp(&b.needs_you),
            "tokens" => a.tokens.unwrap_or(0).cmp(&b.tokens.unwrap_or(0)),
            "cost" => a.cost.unwrap_or(0.0).total_cmp(&b.cost.unwrap_or(0.0)),
            _ => std::cmp::Ordering::Equal,
        };
        let ord = ord.then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        match dir {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        }
    });
    rows
}

fn activity_header(table_parts: &TableParts) -> View {
    row()
        .px(px(16.0))
        .h(px(32.0))
        .gap(px(12.0))
        .child(
            table_parts.bind_column_header(
                view()
                    .flex_1()
                    .min_w(px(160.0))
                    .cursor_pointer()
                    .child(caption("Project")),
                "project",
                "Project",
            ),
        )
        .child(
            table_parts.bind_column_header(
                view()
                    .w(px(COL_STATUS))
                    .cursor_pointer()
                    .child(caption("Status")),
                "status",
                "Status",
            ),
        )
        .child(table_parts.bind_column_header(
            view().flex_1().cursor_pointer().child(caption("Activity")),
            "activity",
            "Activity",
        ))
        .child(
            table_parts.bind_column_header(
                view()
                    .w(px(COL_NEEDS))
                    .cursor_pointer()
                    .child(caption("Needs you")),
                "needs_you",
                "Needs you",
            ),
        )
        .child(
            table_parts.bind_column_header(
                view()
                    .w(px(COL_TOKENS))
                    .cursor_pointer()
                    .child(caption("Tokens")),
                "tokens",
                "Tokens",
            ),
        )
        .child(
            table_parts.bind_column_header(
                view()
                    .w(px(COL_COST))
                    .cursor_pointer()
                    .child(caption("Cost")),
                "cost",
                "Cost",
            ),
        )
}

fn activity_row_view(
    store: Store,
    table_parts: &TableParts,
    item: ReadSignal<ActivityRow>,
) -> View {
    let initial = item.get_untracked();
    let target = initial.target.clone();
    let row_id = activity_row_id(&target);
    let row_label = initial.name.clone();
    let row_id_press = row_id.clone();
    let table_press = table_parts.clone();

    let row_el = row()
        .px(px(16.0))
        .min_h(px(48.0))
        .py(px(8.0))
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .child(
            table_parts.bind_cell(
                column()
                    .gap(px(2.0))
                    .flex_1()
                    .min_w(px(160.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(status_dot(8.0, move || status_led(item.get().status)))
                            .child(
                                body(move || item.get().name)
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate(),
                            ),
                    )
                    .child(path(move || item.get().detail).truncate().pl(px(16.0))),
            ),
        )
        .child(table_parts.bind_cell(view().w(px(COL_STATUS)).child(
            small(move || item.get().status.to_string()).text_color(move || {
                let st = item.get().status;
                if st == "idle" {
                    ink::muted()
                } else {
                    status_led(st)
                }
            }),
        )))
        .child(
            table_parts.bind_cell(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(small(move || item.get().activity).truncate()),
            ),
        )
        .child(table_parts.bind_cell(view().w(px(COL_NEEDS)).child(when(
            move || item.get().needs_you > 0,
            move || badge(move || item.get().needs_you.to_string()),
        ))))
        .child(
            table_parts.bind_cell(view().w(px(COL_TOKENS)).child(mono_small(move || {
                item.get()
                    .tokens
                    .map(compact_tokens)
                    .unwrap_or_else(|| "—".into())
            }))),
        )
        .child(
            table_parts.bind_cell(view().w(px(COL_COST)).child(mono_small(move || {
                item.get()
                    .cost
                    .map(compact_cost)
                    .unwrap_or_else(|| "—".into())
            }))),
        );

    table_parts
        .bind_row(row_el, row_id, row_label)
        .on_press(move || {
            let _ = table_press.select_row(&row_id_press);
            match &target {
                ActivityTarget::Project(pk) => store.select_project(pk),
                ActivityTarget::Instance(k) => store.select_instance(k),
            }
        })
}

fn activity_summary(rows: &[ActivityRow]) -> String {
    let running = rows.iter().filter(|r| r.status == "running").count();
    let needs: usize = rows.iter().map(|r| r.needs_you).sum();
    let cost: f64 = rows.iter().filter_map(|r| r.cost).sum();
    let mut parts = vec![format!(
        "{} {}",
        rows.len(),
        if rows.len() == 1 {
            "workspace"
        } else {
            "workspaces"
        }
    )];
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if needs > 0 {
        parts.push(format!("{needs} waiting for you"));
    }
    if cost > 0.0 {
        parts.push(format!("{} this session", compact_cost(cost)));
    }
    parts.join(" · ")
}

fn onboarding(store: Store) -> View {
    column()
        .gap(px(16.0))
        .pt(px(96.0))
        .max_w(px(520.0))
        .child(display("Start with a project"))
        .child(
            body(
                "Alan works inside a folder you choose. Open a project to start a session \
                 there, or use Quick Chat for something that doesn't belong to a project.",
            )
            .text_color(ink::muted()),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized(
                    "Open Project…",
                    Tone::Primary,
                    BtnSize::Md,
                    move || store.pick_project(),
                ))
                .child(button_sized(
                    "Quick Chat",
                    Tone::Plain,
                    BtnSize::Md,
                    move || store.open_scratchpad(),
                )),
        )
        .child(
            row()
                .gap(px(16.0))
                .pt(px(8.0))
                .child(shortcut_hint("Open project", "⌘O"))
                .child(shortcut_hint("Commands", "⌘K"))
                .child(shortcut_hint("Settings", "⌘,")),
        )
}

fn activity_home(store: Store) -> View {
    let is_empty =
        move || store.projects.with(Vec::is_empty) && store.instances.with(Vec::is_empty);
    let table = move || {
        let sort_state: Signal<Option<(String, SortDirection)>> = signal(None);
        let sorted_rows = move || {
            let sort = sort_state.get();
            sort_activity_rows(
                activity_rows(store),
                sort.as_ref().map(|(col, dir)| (col.as_str(), *dir)),
            )
        };
        let table_parts = use_table_parts(
            TablePartsConfig::new(ids::HOME_ACTIVITY_TABLE, "Activity Workspaces", Vec::new())
                .rows_fn(move || {
                    untracked(sorted_rows)
                        .into_iter()
                        .map(|r| TableRowMeta::new(activity_row_id(&r.target), r.name))
                        .collect()
                })
                .on_sort(move |col, dir| {
                    let next = col.zip(dir).map(|(c, d)| (c.to_string(), d));
                    let _ = sort_state.try_set(next);
                })
                .section("Home"),
        );
        let row_table_parts = table_parts.clone();
        column()
            .gap(px(16.0))
            .py(px(32.0))
            .child(
                row()
                    .gap(px(8.0))
                    .items_end()
                    .child(
                        column()
                            .gap(px(4.0))
                            .flex_1()
                            .child(display("Activity"))
                            .child(small(move || activity_summary(&activity_rows(store)))),
                    )
                    .child(button_sized(
                        "Rescan",
                        Tone::Quiet,
                        BtnSize::Sm,
                        move || {
                            store.scan();
                            store.refresh_projects();
                        },
                    ))
                    .child(button_sized(
                        "Quick Chat",
                        Tone::Plain,
                        BtnSize::Sm,
                        move || store.open_scratchpad(),
                    ))
                    .child(button_sized(
                        "Open Project…",
                        Tone::Primary,
                        BtnSize::Sm,
                        move || store.pick_project(),
                    )),
            )
            .child(
                table_parts.bind_root(
                    card()
                        .overflow_hidden()
                        .child(activity_header(&table_parts))
                        .child(divider_h())
                        .child(table_parts.bind_row_group(column().gap(px(0.0)).child(each(
                            sorted_rows,
                            |r: &ActivityRow| activity_row_id(&r.target),
                            move |item, idx| {
                                column()
                                    .gap(px(0.0))
                                    .child(when(move || idx.get() > 0, divider_h))
                                    .child(activity_row_view(store, &row_table_parts, item))
                            },
                        )))),
                ),
            )
            .child(when(
                move || !store.candidates.with(Vec::is_empty),
                move || {
                    column()
                        .gap(px(8.0))
                        .child(section("Terminal sessions you can attach"))
                        .child(card().child(each(
                            move || store.candidates.get(),
                            |c| c.status.boot_id.clone(),
                            move |item, _| {
                                let cand = item.get();
                                let attach_cand = cand.clone();
                                row()
                                    .px(px(16.0))
                                    .h(px(40.0))
                                    .gap(px(12.0))
                                    .child(mono(format!("alan · {}", cand.short_id())))
                                    .child(path(format!("pid {}", cand.status.pid)))
                                    .child(view().flex_1())
                                    .child(button_sized(
                                        "Attach",
                                        Tone::Plain,
                                        BtnSize::Xs,
                                        move || store.attach(attach_cand.clone()),
                                    ))
                            },
                        )))
                },
            ))
    };
    view().flex().flex_col().flex_1().min_h(px(0.0)).child(
        scroll().flex_1().min_h(px(0.0)).child(reading_width(
            HOME_WIDTH,
            view()
                .child(when(is_empty, move || onboarding(store)))
                .child(when(move || !is_empty(), table)),
        )),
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
fn is_empty_live_session(i: &Instance) -> bool {
    i.link == Link::Live
        && i.snap.activity != Activity::Running
        && user_messages(i) == 0
        && !i.snap.messages.iter().any(|m| m.role == Role::Assistant)
        && i.live.is_empty()
        && i.snap.requests.is_empty()
}

fn empty_live_session(store: Store) -> View {
    column()
        .gap(px(4.0))
        .pt(px(48.0))
        .child(title(move || {
            if store.focused().is_some_and(|i| i.is_scratchpad()) {
                "Quick Chat"
            } else {
                "Session ready"
            }
        }))
        .child(small(move || {
            if store.focused().is_some_and(|i| i.is_scratchpad()) {
                "Ask anything. Quick Chat is ephemeral and stays out of your projects."
            } else {
                "Send a message below. It also appears in any terminal attached to this session."
            }
        }))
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
    let is_empty = move || store.focused().is_some_and(|i| is_empty_live_session(&i));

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
                    .py(px(24.0))
                    .child(when(
                        move || !has_focus() && has_project(),
                        move || project_launchpad(store),
                    ))
                    .child(when(has_focus, move || {
                        column()
                            .gap(px(16.0))
                            .child(lost_banner(store))
                            .child(notice_banner(store))
                            .child(when(is_empty, move || empty_live_session(store)))
                            .child(when(
                                move || !is_empty(),
                                move || {
                                    column()
                                        .gap(px(16.0))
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

fn normalize_isolation_badge(raw: &str) -> String {
    match IsolationBacking::parse(raw) {
        Some(IsolationBacking::Cow) => "CoW".into(),
        Some(IsolationBacking::GitWorktree) => "Git worktree".into(),
        Some(IsolationBacking::Shared) => "Shared".into(),
        Some(IsolationBacking::ReadOnly) => "RO".into(),
        None => raw.trim().to_string(),
    }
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
    row()
        .px(px(12.0))
        .py(px(10.0))
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            store.draft.set(prompt.to_string());
            store.submit(false);
        })
        .child(
            column()
                .gap(px(2.0))
                .flex_1()
                .child(body(title_text).font_weight(FontWeight::MEDIUM))
                .child(small(summary)),
        )
        .child(caption("Send"))
}

fn project_launchpad(store: Store) -> View {
    let starting_banner = when(
        move || store.is_starting_selected_project(),
        move || {
            row()
                .p(px(12.0))
                .gap(px(8.0))
                .rounded(px(R_MD))
                .bg(ink::warn_wash())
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
        .border_color(ink::danger())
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
    let children = move || {
        store
            .focused()
            .map(|i| {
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
    };
    view().child(when(
        move || !children().is_empty(),
        move || {
            column()
                .gap(px(8.0))
                .child(section("Subagents"))
                .child(card().overflow_hidden().child(each(
                    children,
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
                        let iso = normalize_isolation_badge(&p.isolation);
                        let active = cur == p.agent_path;
                        let title_text = if p.title.trim().is_empty() {
                            "Process".to_string()
                        } else {
                            p.title.clone()
                        };
                        column()
                            .gap(px(0.0))
                            .child(when(move || idx.get() > 0, divider_h))
                            .child(
                                row()
                                    .px(px(12.0))
                                    .h(px(40.0))
                                    .gap(px(10.0))
                                    .cursor_pointer()
                                    .bg(if active {
                                        ink::accent_wash()
                                    } else {
                                        ink::clear()
                                    })
                                    .hover(|s| s.bg(ink::hover()))
                                    .on_press(move || store.reveal_process(&fk, &target))
                                    .child(avatar::agent_avatar(
                                        seed,
                                        AvatarRole::Worker,
                                        move || p_status.clone(),
                                        16.0,
                                    ))
                                    .child(
                                        body(title_text).font_weight(FontWeight::MEDIUM).truncate(),
                                    )
                                    .child(mono_small(format!("#{}", p.pid)))
                                    .child(tag(iso))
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
                                    .map(|n| n.kind)
                                    .unwrap_or_default()
                            })
                            .text_size(px(ts::CAPTION))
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
                .p(px(16.0))
                .gap(px(6.0))
                .child(section("Plan"))
                .child(each(
                    steps,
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
            || small("No messages yet."),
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
        .child(kept_work::receipts(store))
        .child(actions(store))
}

mod kept_work;

pub(crate) fn message_row(message: Message) -> View {
    let (label, mark, content) = match message.role {
        Role::Assistant => (
            "Alan",
            ink::accent(),
            view().child(
                text_view()
                    .markdown(Some(SharedString::from(message.text)))
                    .selectable(true),
            ),
        ),
        Role::User => (
            "You",
            ink::sidebar(),
            view().child(body(message.text).line_height(px(21.)).selectable(true)),
        ),
        Role::Command => (
            "Command",
            ink::sidebar(),
            view().child(mono(message.text).selectable(true)),
        ),
    };
    view()
        .flex()
        .flex_row()
        .gap(px(12.))
        .child(
            view()
                .flex()
                .items_center()
                .justify_center()
                .w(px(25.))
                .h(px(25.))
                .bg(mark)
                .child(
                    view()
                        .border_2()
                        .border_color(if message.role == Role::Assistant {
                            hex(0xffffff)
                        } else {
                            ink::muted()
                        })
                        .w(px(13.))
                        .h(px(13.))
                        .rounded(px(7.)),
                ),
        )
        .child(
            column()
                .flex_1()
                .min_w(px(0.))
                .gap(px(9.))
                .child(body(label).font_weight(FontWeight::BOLD))
                .child(content),
        )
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
                let raw = i.snap.actions[n.saturating_sub(16)..]
                    .iter()
                    .filter(|action| {
                        !i.snap
                            .completed
                            .iter()
                            .any(|item| item.action_id == action.id)
                    })
                    .cloned()
                    .collect();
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
    let mut cells = Vec::new();
    if let Some(ms) = t.elapsed_ms {
        cells.push(("elapsed", compact_ms(ms)));
    }
    if let Some(in_tok) = t.input_tokens {
        cells.push(("turn in", compact_tokens(in_tok)));
    }
    if let Some(out_tok) = t.output_tokens {
        cells.push(("turn out", compact_tokens(out_tok)));
    }
    if let Some(cache_tok) = t.cache_tokens {
        cells.push(("turn cache", compact_tokens(cache_tok)));
    }
    if let Some(cost) = t.cost_usd {
        cells.push(("turn cost", compact_cost(cost)));
    }
    if let Some(turns) = t.turns {
        cells.push(("turns", turns.to_string()));
    }
    if let Some(tools) = t.tool_count {
        cells.push(("tools", tools.to_string()));
    }
    if let Some(iso) = t.isolation {
        cells.push(("backing", iso.label().to_string()));
    }
    cells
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

fn build_handoff_receipt(i: &Instance) -> Option<HandoffReceiptData> {
    if i.link != Link::Live
        || !i.snap_current()
        || i.snap.child_issue.is_some()
        || !matches!(i.snap.activity, Activity::Idle | Activity::Paused)
        || !i.live.is_empty()
        || user_messages(i) == 0
        || !has_completed_work(i)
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
            let confirm_rollback = signal(false);

            let status_led_color = match activity {
                Activity::Paused => ink::wait(),
                _ => ink::run(),
            };
            let status_label = match activity {
                Activity::Paused => "Paused",
                _ => "Turn idle",
            };

            let mut receipt = card().p(px(16.0)).gap(px(12.0)).child(
                row()
                    .gap(px(8.0))
                    .items_start()
                    .child(status_dot(8.0, move || status_led_color).mt(px(6.0)))
                    .child(
                        column()
                            .gap(px(2.0))
                            .flex_1()
                            .child(caption(status_label))
                            .child(body(verdict).font_weight(FontWeight::MEDIUM)),
                    ),
            );

            if !proofs.is_empty() {
                let mut proof_row = row().gap(px(6.0));
                for p in proofs {
                    let label = if branch.is_some() {
                        format!("✓ {p}")
                    } else {
                        format!("Local command · {p} · completed")
                    };
                    proof_row = proof_row.child(tag_toned(label, ink::run(), ink::run_wash()));
                }
                receipt = receipt.child(proof_row);
            }

            // Topology-agnostic Delivery Anchor
            let anchor = match &branch {
                Some(b) => {
                    let mut anchor_row = row()
                        .gap(px(8.0))
                        .child(caption(format!("Selected · {}", b.delivery.label())))
                        .child(mono_small(b.name.clone()).text_color(ink::text()));
                    if let Some(base) = &b.base {
                        anchor_row = anchor_row.child(caption(format!("from {base}")));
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
                        anchor_row = anchor_row.child(if is_fb {
                            tag_toned(label, ink::wait(), ink::warn_wash())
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
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(R_SM))
                    .bg(ink::well())
                    .gap(px(16.0))
                    .flex_wrap();
                for (k, v) in cells {
                    strip = strip.child(
                        row()
                            .gap(px(4.0))
                            .child(caption(k))
                            .child(mono_small(v).text_color(ink::text())),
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
                            .p(px(12.0))
                            .gap(px(4.0))
                            .rounded(px(R_SM))
                            .bg(ink::well());
                        for cmd in &cmd_list {
                            box_col = box_col.child(mono_small(format!("$ {cmd}")));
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
                            let boot = source_key.clone();
                            let agent = agent_path.clone();
                            row()
                                .gap(px(4.0))
                                .child(button_sized(
                                    "Rewind last turn (context only)",
                                    Tone::Danger,
                                    BtnSize::Xs,
                                    move || {
                                        confirm_rollback.set(false);
                                        let target = store.confirm_tape(
                                            &boot,
                                            &agent,
                                            &format!("{tape_hash:016x}"),
                                        );
                                        if let Err(reason) = target.and_then(|_| {
                                            store.rollback_instance_turns(&boot, &agent, 1)
                                        }) {
                                            store.toast.set(Some((reason, false)));
                                        }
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
    let Some(i) = store.focused() else {
        return Vec::new();
    };
    store
        .attention()
        .into_iter()
        .filter(|a| a.key == i.key() && a.agent == i.agent_path())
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
            row().gap(px(6.0)).child(status_dot(8.0, ink::wait)).child(
                small("Needs you")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink::wait()),
            ),
        )
        .child(title(request.title.clone()));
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
                .bg(ink::well())
                .child(tactile::stagger_content(inner, 60.0, 120.0));
            tactile::reveal(well, 0.0, -6.0, None, tactile::EXPAND_MS, true)
        },
    );

    let mut choices = row().gap(px(8.0));
    if !request.answerable_here() {
        choices = choices
            .child(small(
                "This form has several fields. Answer it in the terminal.",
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
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::line_strong())
                    .bg(ink::card())
                    .child(answer_input),
            )
            .child(button("Answer", Tone::Primary, move || {
                let answer = store.answer_draft.get_untracked();
                store.respond(&send, &answer)
            }));
    }

    let decision_card = card()
        .border_color(ink::wait())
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlashCommandHint {
    command: &'static str,
    description: &'static str,
    hint: &'static str,
}

const SLASH_COMMANDS: &[SlashCommandHint] = &[
    SlashCommandHint {
        command: "/mount",
        description: "Mount a host folder (read-only by default)",
        hint: "⌘⇧M",
    },
    SlashCommandHint {
        command: "/tape",
        description: "Show the tape and checkpoints",
        hint: "⌘T",
    },
    SlashCommandHint {
        command: "/diff",
        description: "Show changes",
        hint: "⌘D",
    },
    SlashCommandHint {
        command: "/attach",
        description: "Copy the terminal attach command",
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
        || store.desktop.delegation.get_untracked()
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

fn usage_readout(i: &Instance) -> Option<String> {
    let u = i.snap.usage.as_ref()?;
    let mut parts = Vec::new();
    if u.context_window > 0 {
        let pct = (u.context_tokens as f64 / u.context_window as f64 * 100.0).round();
        parts.push(format!("ctx {pct:.0}%"));
    }
    if u.session_tokens > 0 {
        parts.push(format!("session {} tok", compact_tokens(u.session_tokens)));
    }
    if let Some(cost) = u.session_cost_usd {
        parts.push(format!("session {}", compact_cost(cost)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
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
        .border_color(ink::line())
        .bg(ink::well())
        .child(
            row()
                .gap(px(6.0))
                .cursor_pointer()
                .on_press(move || {
                    active_chip_path.set(Some(toggle_path.clone()));
                    store.toggle_mount_chip_rw(&toggle_path);
                })
                .child(mono_small(chip.display_name()).text_color(ink::text()))
                .child(tag_toned(chip.mode_label(), mode_fg, mode_bg)),
        )
        .child(
            view()
                .w(px(18.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || store.remove_mount_chip(&remove_path))
                .child(caption("✕")),
        )
}

fn popover_row(label: impl IntoReactive<SharedString>) -> View {
    row()
        .px(px(8.0))
        .h(px(28.0))
        .rounded(px(R_SM))
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .child(small(label).text_color(ink::text()))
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
    let posture_open = signal(false);
    let posture_popover_parts = use_popover_parts(
        PopoverPartsConfig::from_signal(
            ids::COMPOSER_POSTURE_POPOVER,
            "Trust Posture",
            posture_open,
        )
        .section("Composer")
        .disabled_fn(move || untracked(|| store.focused()).is_some()),
    );

    effect(move || {
        let cur_key = store
            .focused()
            .map(|i| i.key().to_string())
            .or_else(|| store.focused_project().map(|p| p.project_key));
        let changed = last_target_key.with_untracked(|prev| *prev != cur_key);
        if changed {
            last_target_key.set(cur_key);
            posture_open.set(false);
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
            }
        },
    );

    // Escape cascade is unified globally through `AgentLayerStack` (`crate::handle_escape`).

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
                .child(caption("Click or Tab to switch RO/RW"))
        },
    );

    let slash_hints = move || matching_slash_commands(&store.draft.get());
    let slash_popover = when(
        move || !slash_hints().is_empty(),
        move || {
            card()
                .p(px(4.0))
                .gap(px(2.0))
                .shadow(floating())
                .child(each(
                    slash_hints,
                    |h: &&SlashCommandHint| h.command,
                    move |item, _| {
                        let h = item.get();
                        let cmd = h.command;
                        row()
                            .px(px(8.0))
                            .h(px(28.0))
                            .rounded(px(R_SM))
                            .gap(px(8.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(ink::hover()))
                            .on_press(move || {
                                run_local_slash_command(store, cmd);
                            })
                            .child(mono(h.command))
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
            card()
                .p(px(4.0))
                .gap(px(2.0))
                .shadow(floating())
                .child(each(
                    at_mentions,
                    |(rel, kind): &(String, &'static str)| (rel.clone(), *kind),
                    move |item, _| {
                        let (rel, kind) = item.get();
                        let insert_rel = rel.clone();
                        row()
                            .px(px(8.0))
                            .h(px(28.0))
                            .rounded(px(R_SM))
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

    let posture_popover_content = posture_popover_parts.clone();
    let posture_popover = when(
        move || posture_open.get() && store.focused().is_none(),
        move || {
            let mut menu = card()
                .p(px(4.0))
                .gap(px(2.0))
                .w(px(320.0))
                .shadow(floating())
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(6.0))
                        .child(caption("Trust posture for the next session")),
                );
            for (posture, summary) in [
                (Posture::Governed, "Asks before effects outside the sandbox"),
                (Posture::Smart, "Lets a reviewer approve routine effects"),
                (Posture::Trusted, "Runs without approval prompts"),
            ] {
                let close_popover = posture_popover_content.clone();
                menu = menu.child(
                    popover_row(format!("{} — {summary}", posture.label()))
                        .bg(move || {
                            if store.default_posture.get() == posture {
                                ink::select()
                            } else {
                                ink::clear()
                            }
                        })
                        .on_press(move || {
                            store.default_posture.set(posture);
                            store.persist_prefs();
                            let _ = close_popover.close();
                        }),
                );
            }
            posture_popover_content.bind_content(menu)
        },
    );

    let submit_action = move || submit_composer_or_slash(store);
    let draft_input = {
        let inp = input()
            .auto_focus(true)
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .text_size(px(ts::BODY))
            .placeholder(move || {
                if store
                    .focused()
                    .is_some_and(|i| i.snap.activity == Activity::Running)
                {
                    "Queue a follow-up, or ⌘↩ to steer the current run"
                } else if store.focused().is_some_and(|i| i.is_scratchpad()) {
                    "Ask anything"
                } else {
                    "Message Alan · ! runs a command · @ adds context · / for commands"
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

    let posture_trigger_parts = posture_popover_parts.clone();
    let posture_control = move || {
        if let Some(i) = store.focused() {
            let label = active_posture_label(&i.posture, i.is_tty());
            tag(label)
        } else {
            posture_trigger_parts.bind_trigger(button_sized_view(
                move || format!("{} ▾", store.default_posture.get().label()),
                Tone::Quiet,
                BtnSize::Xs,
            ))
        }
    };

    let action_buttons = {
        let submit_parts = submit_parts.clone();
        let steer_parts = steer_parts.clone();
        let interrupt_parts = interrupt_parts.clone();
        move || {
            if running() {
                let queue_btn = if let Some(p) = &submit_parts {
                    p.bind_trigger(button_sized_view("Queue", Tone::Plain, BtnSize::Xs))
                } else {
                    button_sized("Queue", Tone::Plain, BtnSize::Xs, submit_action)
                };
                let steer_btn = if let Some(p) = &steer_parts {
                    p.bind_trigger(button_sized_view("Steer", Tone::Plain, BtnSize::Xs))
                } else {
                    button_sized("Steer", Tone::Plain, BtnSize::Xs, move || {
                        store.submit(true);
                    })
                };
                let stop_btn = if let Some(p) = &interrupt_parts {
                    p.bind_trigger(button_sized_view("Stop", Tone::Danger, BtnSize::Xs))
                } else {
                    button_sized("Stop", Tone::Danger, BtnSize::Xs, move || store.interrupt())
                };
                row()
                    .gap(px(6.0))
                    .child(queue_btn)
                    .child(steer_btn)
                    .child(stop_btn)
            } else {
                let send_btn = if let Some(p) = &submit_parts {
                    p.bind_trigger(button_sized_view("Send", Tone::Primary, BtnSize::Xs))
                } else {
                    button_sized("Send", Tone::Primary, BtnSize::Xs, submit_action)
                };
                row().child(send_btn)
            }
        }
    };

    let hints = move || {
        if running() {
            row()
                .gap(px(10.0))
                .child(shortcut_hint("queue", "↩"))
                .child(shortcut_hint("steer", "⌘↩"))
                .child(shortcut_hint("stop", "Esc"))
        } else {
            row()
                .gap(px(10.0))
                .child(shortcut_hint("send", "↩"))
                .child(shortcut_hint("newline", "⇧↩"))
        }
    };

    column()
        .gap(px(8.0))
        .child(slash_popover)
        .child(mention_popover)
        .child(posture_popover)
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
            column()
                .gap(px(8.0))
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(8.0))
                .rounded(px(R_MD + 2.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::card())
                .shadow(lifted())
                .on_file_drop(move |ev: &FileDropEvent| {
                    handle_dropped_files(store, &ev.uris);
                })
                .child(chips_row)
                .child(
                    row()
                        .gap(px(8.0))
                        .items_start()
                        .child(when(is_cmd, || {
                            tag_toned("CMD", ink::accent(), ink::accent_wash())
                        }))
                        .child(view().flex_1().min_w(px(0.0)).child(draft_input)),
                )
                .child(
                    row()
                        .gap(px(6.0))
                        .child(button_sized("Mount", Tone::Quiet, BtnSize::Xs, move || {
                            store.open_mount_picker();
                        }))
                        .child(view().child(each(
                            move || {
                                vec![(
                                    store.focused().map(|i| (i.posture.clone(), i.is_tty())),
                                    store.default_posture.get().label(),
                                )]
                            },
                            Clone::clone,
                            move |_, _| posture_control(),
                        )))
                        .child(view().flex_1())
                        .child(
                            mono_small(move || {
                                store
                                    .focused()
                                    .as_ref()
                                    .and_then(usage_readout)
                                    .unwrap_or_default()
                            })
                            .text_color(ink::faint()),
                        )
                        .child(view().child(each(
                            move || vec![running()],
                            |r: &bool| *r,
                            move |_, _| hints(),
                        )))
                        .child(view().child(each(
                            move || vec![running()],
                            |r: &bool| *r,
                            move |_, _| action_buttons(),
                        ))),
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
            root: Some("fixture".into()),
            delivery: Default::default(),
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
    fn only_observed_local_commands_survive_until_the_next_possible_edit() {
        let local = |raw| ActionReceipt::from_files("a0", "bash", "completed", raw);
        let passing = local(
            r#"{"title":"Bash cargo test","exit_code":0,"presentation":{"form":"command","cmdline":"cargo test","exit_code":0}}"#,
        );
        assert_eq!(
            collect_proof_chips(&[], std::slice::from_ref(&passing)),
            ["cargo test"]
        );
        for raw in [
            r#"{"title":"Bash cargo test"}"#,
            r#"{"title":"Bash cargo test","presentation":{"form":"command","cmdline":"cargo test\ntrue","exit_code":0}}"#,
            r#"{"command":"echo 'cargo test ok'"}"#,
            r#"{"command":"cargo test || true"}"#,
            r#"{"command":"cargo test","exit_code":101}"#,
            r#"{"command":"cargo test","success":false}"#,
        ] {
            assert!(collect_proof_chips(&[], &[local(raw)]).is_empty(), "{raw}");
        }
        let edit = ActionReceipt::from_files("a1", "write_file", "completed", "{}");
        assert!(collect_proof_chips(&[], &[passing, edit]).is_empty());
    }

    #[test]
    fn proof_chips_scope_to_current_turn_and_invalidate_superseded_checks() {
        use crate::model::tag_current_turn_actions;

        let u1 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s1","content":"run tests"}
"#;
        let a1 = br#"{"version":1,"kind":"message","role":"assistant","content":"all green"}
"#;
        let u2 = br#"{"version":1,"kind":"message","role":"user","submission_id":"s2","content":"update code"}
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
            root: Some("fixture".into()),
            delivery: Default::default(),
            name: "cand".into(),
            status: "selected".into(),
            base: Some("base".into()),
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
    fn selected_conflict_never_borrows_a_siblings_proof() {
        let record = |id: &str, status: &str, checks: &str, delivery: &str| {
            let row = serde_json::json!({"id":id,"version":1,"base":"base","status":status,
                "workspace_ref":format!("work-{id}"),"root":format!("sha256:{}","a".repeat(64)),
                "checks_summary":checks,"delivery":delivery});
            crate::model::parse_branch_record(id, &serde_json::to_vec(&row).unwrap())
        };
        let a = record("a", "selected", "cargo check failed", "conflict");
        let b = record("b", "active", "cargo test ok", "applied");
        let mut actions = vec![ActionReceipt::from_files(
            "a1",
            "bash",
            "completed",
            r#"{"command":"cargo test"}"#,
        )];
        actions[0].in_current_turn = true;
        assert_eq!(a.delivery.label(), "Conflict");
        assert_eq!(b.delivery.label(), "Applied");
        assert!(collect_proof_chips(&[b.clone(), a.clone()], &actions).is_empty());
        assert!(crate::model::selected_candidate(std::slice::from_ref(&b)).is_none());
        for (state, label) in [
            ("prepared", "Prepared"),
            ("applying", "Applying"),
            ("recovery_required", "Recovery required"),
            ("done", "Delivery unknown"),
        ] {
            let selected = record("s", "selected", "cargo check ok", state);
            assert_eq!(selected.delivery.label(), label);
            assert_eq!(
                collect_proof_chips(&[selected.clone(), b.clone()], &actions),
                ["cargo check ok"]
            );
            assert!(collect_proof_chips(&[selected, a.clone()], &actions).is_empty());
        }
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
                role: Role::User,
                text: "go".into(),
            });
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
                writes: Vec::new(),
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

        // A new turn can produce an identical verdict, proof set and telemetry.
        // Its receipt must not inherit the previous Rewind confirmation.
        let mut changed = mk_instance("boot-a", "/agent/1", "Done A");
        changed.snap.tape_hash = 42;
        let newer = build_handoff_receipt(&changed).unwrap();
        assert_ne!(handoff_receipt_key(&ra), handoff_receipt_key(&newer));
        changed.snap.child_issue = Some(crate::client::ChildIssue::Exited);
        assert!(build_handoff_receipt(&changed).is_none());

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
            writes: Vec::new(),
            managed: true,
            ephemeral: true,
            project_name: Some("Quick Chat".into()),
            project_dir: None,
            posture: "governed".into(),
        };

        assert!(is_empty_live_session(&inst));
        assert_eq!(build_handoff_receipt(&inst), None);

        // Boot-time work (a turn, a read action) without a user message is not a handoff.
        inst.snap.telemetry.turns = Some(1);
        inst.snap.actions.push(ActionReceipt {
            id: "a0".into(),
            name: "read_file".into(),
            status: "ok".into(),
            title: "read AGENTS.md".into(),
            command: None,
            in_current_turn: true,
        });
        assert!(is_empty_live_session(&inst));
        assert_eq!(build_handoff_receipt(&inst), None);

        inst.snap.messages.push(Message {
            role: Role::User,
            text: "Say hello".into(),
        });
        assert!(!is_empty_live_session(&inst));
        assert!(build_handoff_receipt(&inst).is_some());

        inst.snap.telemetry.turns = None;
        inst.snap.actions.clear();
        inst.snap.messages.push(Message {
            role: Role::Assistant,
            text: "Hello!".into(),
        });
        assert!(build_handoff_receipt(&inst).is_some());
    }

    #[test]
    fn activity_rows_cover_projects_and_unbound_sessions_with_shared_status() {
        use crate::cli_bridge::ProjectCountsDto;

        let tmp = std::env::temp_dir();
        let project = ProjectRecordDto {
            project_key: "p1".into(),
            canonical_root_path: tmp.clone(),
            grant_ref: None,
            counts: ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 3,
            streams: Vec::new(),
        };
        let rows = build_activity_rows(std::slice::from_ref(&project), &[], |_| false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target, ActivityTarget::Project("p1".into()));
        assert_eq!(rows[0].status, "idle");
        assert_eq!(rows[0].activity, "3 unread inbox updates");
        assert_eq!(rows[0].tokens, None);

        let starting = build_activity_rows(std::slice::from_ref(&project), &[], |_| true);
        assert_eq!(starting[0].status, "starting");

        let summary = activity_summary(&rows);
        assert_eq!(summary, "1 workspace");

        let make_inst = |boot_id: &str, link: Link| {
            use crate::discovery::{Candidate, HostStatus};
            Instance {
                candidate: Candidate {
                    runtime_dir: PathBuf::from(format!("/tmp/{boot_id}")),
                    status: HostStatus {
                        version: 2,
                        local_attachment_protocol_version: 4,
                        boot_id: boot_id.into(),
                        pid: 1,
                        readiness: "ready".into(),
                        socket: PathBuf::from(format!("/tmp/{boot_id}/namespace.ap.sock")),
                    },
                },
                agent: Some("/agent/root".into()),
                focus_epoch: 0,
                link,
                snap: crate::client::Snapshot {
                    agent: "/agent/root".into(),
                    ..crate::client::Snapshot::default()
                },
                live: String::new(),
                output_watermark: 0,
                writes: Vec::new(),
                managed: false,
                ephemeral: false,
                project_name: None,
                project_dir: Some(tmp.clone()),
                posture: "governed".into(),
            }
        };
        let multi = build_activity_rows(
            std::slice::from_ref(&project),
            &[
                make_inst("boot-1", Link::Lost("closed".into())),
                make_inst("boot-2", Link::Live),
            ],
            |_| false,
        );
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].target, ActivityTarget::Project("p1".into()));
        assert_eq!(multi[0].status, "unknown");
        assert_eq!(multi[1].target, ActivityTarget::Instance("boot-1".into()));
        assert_eq!(multi[1].status, "disconnected");
    }

    #[test]
    fn activity_home_registers_table_parts_with_sort_and_selection() {
        use crate::cli_bridge::ProjectCountsDto;
        use nsh_ui_sdk::AgentCoreHarness;
        use nsh_ui_sdk::nsh_ui_agent::{ActOptions, AgentStep};
        use serde_json::json;

        let tmp = std::env::temp_dir();
        let (mut harness, _store) = AgentCoreHarness::mount_with(move || {
            let store = Store::new();
            store.projects.set(vec![
                ProjectRecordDto {
                    project_key: "p_beta".into(),
                    canonical_root_path: tmp.join("beta-proj"),
                    grant_ref: None,
                    counts: ProjectCountsDto::default(),
                    active_non_archived: 0,
                    unread_inbox_count: 0,
                    streams: Vec::new(),
                },
                ProjectRecordDto {
                    project_key: "p_alpha".into(),
                    canonical_root_path: tmp.join("alpha-proj"),
                    grant_ref: None,
                    counts: ProjectCountsDto::default(),
                    active_non_archived: 0,
                    unread_inbox_count: 0,
                    streams: Vec::new(),
                },
            ]);
            let v = activity_home(store);
            (v, store)
        });

        harness.with_agent(|registry| {
            let table = use_part::<TableParts>(ids::HOME_ACTIVITY_TABLE)
                .expect("activity home should register TableParts");
            assert_eq!(table.sort_by(), None);

            let res = registry.act_batch(
                &[
                    AgentStep::new(ids::HOME_ACTIVITY_TABLE, "sort")
                        .with_arg(json!("project"))
                        .with_arg(json!("asc")),
                    AgentStep::new(ids::HOME_ACTIVITY_TABLE, "selectRow")
                        .with_arg(json!("project:p_alpha")),
                ],
                ActOptions::default(),
            );
            assert!(res.ok, "table sort/selectRow failed: {:?}", res.results);
            assert_eq!(table.sort_by().as_deref(), Some("project"));
            assert_eq!(table.selected_rows(), vec!["project:p_alpha".to_string()]);

            // Verify table items reflect the sorted order (alpha before beta).
            let snap = registry.snapshot(&nsh_ui_sdk::nsh_ui_agent::AgentSnapshotOptions {
                include_off_page: Some(true),
                limit: Some(0),
                ..Default::default()
            });
            let table_comp = snap
                .iter()
                .find(|c| {
                    registry.control_id_by_ref(&c.r#ref).as_deref()
                        == Some(ids::HOME_ACTIVITY_TABLE)
                })
                .expect("table component present");
            let asc_order: Vec<&str> = table_comp
                .items
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|i| i.value.as_str())
                .collect();
            assert_eq!(asc_order, vec!["project:p_alpha", "project:p_beta"]);

            let desc_res = registry.act_batch(
                &[AgentStep::new(ids::HOME_ACTIVITY_TABLE, "sort")
                    .with_arg(json!("project"))
                    .with_arg(json!("desc"))],
                ActOptions::default(),
            );
            assert!(
                desc_res.ok,
                "table desc sort failed: {:?}",
                desc_res.results
            );
            let snap_desc = registry.snapshot(&nsh_ui_sdk::nsh_ui_agent::AgentSnapshotOptions {
                include_off_page: Some(true),
                limit: Some(0),
                ..Default::default()
            });
            let table_comp_desc = snap_desc
                .iter()
                .find(|c| {
                    registry.control_id_by_ref(&c.r#ref).as_deref()
                        == Some(ids::HOME_ACTIVITY_TABLE)
                })
                .expect("table component present after desc sort");
            let desc_order: Vec<&str> = table_comp_desc
                .items
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|i| i.value.as_str())
                .collect();
            assert_eq!(desc_order, vec!["project:p_beta", "project:p_alpha"]);
        });
    }

    #[test]
    fn composer_posture_popover_uses_popover_parts_toggle_and_close() {
        use nsh_ui_sdk::nsh_ui_agent::{ActOptions, AgentStep};
        use nsh_ui_sdk::{AgentCoreHarness, PopoverParts};

        let (mut harness, _store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let v = dock(store);
            (v, store)
        });

        harness.with_agent(|registry| {
            let popover = use_part::<PopoverParts>(ids::COMPOSER_POSTURE_POPOVER)
                .expect("composer dock should register posture PopoverParts");
            assert!(!popover.is_open());

            let res = registry.act_batch(
                &[AgentStep::new(ids::COMPOSER_POSTURE_POPOVER, "open")],
                ActOptions::default(),
            );
            assert!(res.ok, "popover open failed: {:?}", res.results);
            assert!(popover.is_open());

            popover.close().expect("popover close");
            assert!(!popover.is_open());
        });
    }
}
