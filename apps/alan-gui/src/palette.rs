//! ⌘K command palette & ⌘M Host Mount picker.
//! Typed navigation and view actions only: never answers a request,
//! never evaluates shell text and never fakes an unsupported write.

use std::collections::HashSet;

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{AgentItem, ChangeSource, OffPageDescriptor, current_change_source};
use nsh_ui_sdk::{
    ComboboxParts, ComboboxPartsConfig, DialogParts, DialogPartsConfig, RovingOrientation,
    use_combobox_parts, use_dialog_parts, use_part, use_revealed_scope_unit,
};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::{StageTab, Store, ThemeMode};
use crate::tactile;

mod bindings;
pub(crate) use bindings::shortcuts;

fn guarded_control_for_command(command: &Command) -> Option<&'static str> {
    use Command::*;
    match command {
        Stage(_) | Window(_) | Agent(..) | Decision(..) | ToggleDesktop | AgentsMonitor
        | Quartermaster | Memory | OpenSettings | NextYield => None,
        ToggleMountFinder => Some(ids::INSPECTOR_FINDER_MOUNT),
        _ => Some("native Alan window"),
    }
}

/// Registers Command Palette (`PALETTE_OPEN` + revealed `PALETTE_QUERY` combobox).
pub(crate) fn register_palette_controls(store: Store) {
    effect(move || {
        if !store.palette_open.get() && store.choosing_boot.get_untracked().is_some() {
            crate::state::spawn_detached(async move {
                if !store.palette_open.try_get().unwrap_or(true) {
                    let _ = store.choosing_boot.try_set(None);
                }
            });
        }
    });
    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::PALETTE_OPEN,
            "Command Palette",
            store.palette_open,
            move |open| {
                if open {
                    store.open_palette();
                } else {
                    store.close_palette();
                }
            },
        )
        .section("Palette")
        .off_page(vec![
            OffPageDescriptor::new("combobox")
                .id(ids::PALETTE_QUERY)
                .label("Command Palette Query")
                .section("Palette")
                .actions(["setQuery", "setValue", "select", "clear"]),
        ]),
    );

    use_revealed_scope_unit(
        move || store.palette_open.get() && !store.desktop.editing_method.get(),
        move || {
            let _ = use_combobox_parts(
                ComboboxPartsConfig::new(
                    ids::PALETTE_QUERY,
                    "Command Palette Query",
                    Vec::new(),
                    || None,
                    move |raw| {
                        let picked = untracked(|| items(store))
                            .into_iter()
                            .find(|item| format!("{:?}", item.command) == raw);
                        let Some(item) = picked else {
                            return Err(format!("unknown command `{raw}`"));
                        };
                        if let Some(guarded_id) = guarded_control_for_command(&item.command)
                            && !matches!(
                                current_change_source(),
                                Some(ChangeSource::Pointer | ChangeSource::Keyboard)
                            )
                        {
                            return Err(format!("command `{raw}` requires `{guarded_id}`"));
                        }
                        if let Some(reason) = item.command.disabled(store) {
                            return Err(reason.into());
                        }
                        run(store, &item.command);
                        Ok(())
                    },
                )
                .items_fn(move || {
                    untracked(|| crate::desktop::island::quick_matches(store))
                        .into_iter()
                        .filter_map(|item| item.agent_item(store))
                        .collect()
                })
                .query_fn(move || untracked(|| store.palette_query.try_get()).unwrap_or_default())
                .on_query_change(move |q| {
                    store.palette_query.set(q.to_string());
                    Ok(())
                })
                .open_fn(move || untracked(|| store.palette_open.try_get()).unwrap_or(false))
                .on_open_change(move |open| {
                    if open {
                        store.open_palette();
                    } else {
                        store.close_palette();
                    }
                    Ok(())
                })
                .orientation(RovingOrientation::Vertical)
                .section("Palette")
                .reveal_by(ids::PALETTE_OPEN, true),
            );
        },
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Window(u64),
    Agent(String, String),
    Work(Box<crate::work::Choice>),
    Decision(String, String, String),
    Files {
        boot: String,
        agent: String,
        path: String,
    },
    ProjectHistory(String),
    StartProject(String, String, std::path::PathBuf),
    NewView,
    NewAgent,
    Independent,

    ToggleDesktop,
    AgentsMonitor,
    InspectOrder,
    CreateDefinition,
    EditDefinition,
    InvokeDefinition(String, u64),
    Quartermaster,
    Memory,
    OpenProject,
    UnboundView,
    OpenMountPicker,
    OpenSettings,
    Models,
    Accounts,
    Pools,
    CheckUpdates,
    SelectProject(String),
    Focus(String),
    Attach(String),
    Scan,
    Stage(StageTab),
    Diff(String),
    NewWorkstream,
    NextYield,
    ToggleMountFinder,
    SetTheme(ThemeMode),
    CopyAttach,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub command: Command,
}

pub fn items(store: Store) -> Vec<Item> {
    items_with_work(store, !store.palette_query.get().trim().is_empty())
}

/// A preview may enumerate the live work corpus before the next search.
pub(crate) fn items_with_work(store: Store, include_work: bool) -> Vec<Item> {
    if let Some(dir) = store.choosing_boot.get() {
        return store.instances.with(|list| {
            list.iter()
                .filter(|i| i.belongs_to(&dir))
                .map(|i| Item {
                    label: format!("{} · {}", i.label(), i.candidate.short_id()),
                    hint: format!("{} · {}", i.agent_path(), i.state_text()),
                    command: Command::Focus(i.key().to_owned()),
                })
                .collect()
        });
    }
    let chrome = crate::platform_chrome::PlatformChrome::current();
    let mut out = vec![
        Item {
            label: "Show or restore desktop".into(),
            hint: String::new(),
            command: Command::ToggleDesktop,
        },
        Item {
            label: "Agents monitor".into(),
            hint: "Live overview".into(),
            command: Command::AgentsMonitor,
        },
        Item {
            label: "New command…".into(),
            hint: "Ask Alan or write a function".into(),
            command: Command::CreateDefinition,
        },
        Item {
            label: "Inspect monitor order".into(),
            hint: "Compare or change priority".into(),
            command: Command::InspectOrder,
        },
        Item {
            label: "Quartermaster".into(),
            hint: "/mnt/package · packages · skills · mcp".into(),
            command: Command::Quartermaster,
        },
        Item {
            label: "Memory".into(),
            hint: "/mnt/mem · notes · recall".into(),
            command: Command::Memory,
        },
        Item {
            label: "New chat".into(),
            hint: format!("Draft  ·  {}", chrome.mod_key("N")),
            command: Command::NewView,
        },
        Item {
            label: "Chat without a project".into(),
            hint: chrome.shift_mod_key("N"),
            command: Command::UnboundView,
        },
        Item {
            label: "Open project…".into(),
            hint: String::new(),
            command: Command::OpenProject,
        },
        Item {
            label: "Mount folder…".into(),
            hint: chrome.shift_mod_key("M"),
            command: Command::OpenMountPicker,
        },
    ];
    let mut desktop = vec![];
    for att in store.attention() {
        desktop.push(Item {
            label: format!("Needs you · {} · {}", att.instance_label, att.request.title),
            hint: att.agent.clone(),
            command: Command::Decision(att.key, att.agent, att.request.id),
        });
    }
    let searching = store.palette_query.with(|q| !q.trim().is_empty());
    let visible = crate::desktop::scope::ScopeMatcher::for_store(store);
    let discoverable = |boot: &str| searching || visible.matches_boot(boot);
    let mut presented = HashSet::new();
    for (id, label, hidden, current) in crate::desktop::window_commands(store) {
        let extra = if let Some((boot, path)) = crate::desktop::destination(store, id) {
            presented.insert((boot.clone(), path.clone()));
            store.instances.with(|list| {
                list.iter()
                    .find(|i| i.key() == boot)
                    .map(|i| format!("Return · {}", i.agent_status(&path)))
                    .unwrap_or_else(|| "Agent · disconnected".into())
            })
        } else {
            "Window".to_owned()
        };
        if current && store.palette_query.with(|q| q.trim().is_empty()) {
            continue;
        }
        desktop.push(Item {
            label,
            hint: if hidden {
                format!("Restore · {extra}")
            } else {
                extra
            },
            command: Command::Window(id),
        });
    }
    store.instances.with(|list| {
        for i in list
            .iter()
            .filter(|i| i.link == crate::state::Link::Live && discoverable(i.key()))
        {
            if include_work && i.snap_current() && crate::activity::fresh(i.snap.observed) {
                for work in &i.snap.work {
                    use crate::work::Destination;
                    let action = match &work.destination {
                        Destination::Focus { path, .. } => {
                            presented.insert((i.key().to_owned(), path.clone()));
                            format!("Focus Agent · {path} · {}", i.agent_status(path))
                        }
                        Destination::Resume(_) => "Resume…".into(),
                        Destination::FromResult(_) => "Start from result…".into(),
                        Destination::Fork(points) => {
                            format!("Fork Tape · {} points…", points.len())
                        }
                        Destination::Inspect(status) => status.clone(),
                    };
                    desktop.push(Item {
                        label: format!("Work · {} · {}", work.title, i.label()),
                        hint: format!("{action} · {}", i.candidate.short_id()),
                        command: Command::Work(Box::new(work.clone())),
                    });
                }
            }
            for p in i.snap.processes.iter().filter(|p| p.status != "exited") {
                let command = Command::Agent(i.key().into(), p.agent_path.clone());
                if !presented.contains(&(i.key().to_owned(), p.agent_path.clone())) {
                    desktop.push(Item {
                        label: format!("Agent · {} · {}   {}", i.label(), p.title, p.agent_path),
                        hint: format!(
                            "{} · {}",
                            i.agent_status(&p.agent_path),
                            i.candidate.short_id()
                        ),
                        command,
                    });
                }
            }
        }
    });
    if let Some(i) = store.focused().filter(|i| visible.matches_boot(i.key())) {
        let selected = i.agent_path();
        let pid = if selected == "/agent/root" && !i.snap.root_agent.is_empty() {
            i.snap.root_agent.clone()
        } else {
            selected.clone()
        };
        let files = |path: String| Command::Files {
            boot: i.key().into(),
            agent: selected.clone(),
            path,
        };
        if i.link == crate::state::Link::Live {
            desktop.push(Item {
                label: format!("Session history · {}", i.label()),
                hint: "Browse & resume…".into(),
                command: files(crate::desktop::HISTORY.into()),
            });
        }
        for (label, path) in [
            ("Files", "/".into()),
            ("Agent files", pid.clone()),
            (
                "Agent Resources",
                format!(
                    "/proc/{}/namespace",
                    pid.rsplit('/').next().unwrap_or_default()
                ),
            ),
            ("aP events", format!("{pid}/events")),
        ] {
            desktop.push(Item {
                label: label.into(),
                hint: path.clone(),
                command: files(path),
            });
        }
        desktop.push(Item {
            label: "Delegate to an Agent…".into(),
            hint: "Read-only background task".into(),
            command: Command::NewAgent,
        });
        if store.new_environment().is_ok() {
            desktop.push(Item {
                label: "Start independent instance".into(),
                hint: crate::host_runner::Posture::Governed.label().into(),
                command: Command::Independent,
            });
        }
    }
    out.append(&mut desktop);
    if searching || !store.attention().is_empty() {
        out.push(Item {
            label: "Go to next decision waiting for you".into(),
            hint: String::new(),
            command: Command::NextYield,
        });
    }
    let root =
        crate::desktop::delegation::dispatch::root(store).filter(|k| visible.matches_boot(k));
    let can_start = store.new_environment().is_ok();
    store.projects.with(|list| {
        for p in list {
            let mut state = if let Some(inst) = store.instance_for_project(p) {
                crate::components::status_word(&inst.state_text()).to_string()
            } else if store.has_project_boot(&p.canonical_root_path) {
                "choose instance".into()
            } else if store.is_starting_project(&p.canonical_root_path) {
                "starting".into()
            } else if !p.path_exists() {
                "unavailable".into()
            } else if p.counts.paused_error > 0 {
                "error".into()
            } else {
                "idle".into()
            };
            if p.unread_inbox_count > 0 {
                state.push_str(&format!(" · {} unread", p.unread_inbox_count));
            }
            if store.has_due_memory_brief(&format!("project:{}", p.project_key)) {
                state.push_str(" · 1 brief");
            }
            if !store.has_project_boot(&p.canonical_root_path)
                && p.path_exists()
                && !store.is_starting_project(&p.canonical_root_path)
                && searching
                && can_start
            {
                out.push(Item {
                    label: format!("Session history · {}", p.display_name()),
                    hint: "Open project to resume…".into(),
                    command: Command::ProjectHistory(p.project_key.clone()),
                });
            }
            out.push(Item {
                label: format!("Go to {}", p.display_name()),
                hint: state,
                command: Command::SelectProject(p.project_key.clone()),
            });
            if let Some(boot) = &root
                && p.grant_ref.is_none()
            {
                out.push(Item {
                    label: format!("Start from Root · {}", p.decision_label(list)),
                    hint: "New work · Review goal and access…".into(),
                    command: Command::StartProject(
                        boot.clone(),
                        p.project_key.clone(),
                        p.canonical_root_path.clone(),
                    ),
                });
            }
        }
    });
    store.instances.with(|list| {
        for i in list.iter().filter(|i| discoverable(i.key())) {
            if presented.contains(&(i.key().to_owned(), i.agent_path())) {
                continue;
            }
            let word = crate::components::status_word(&i.state_text());
            let mut hint = if i.is_tty() {
                format!("terminal · {word}")
            } else {
                word.to_string()
            };
            if i.snap_current()
                && let Some(usage) = crate::canvas::usage_readout(i)
            {
                hint.push_str(&format!(" · {usage}"));
            }
            out.push(Item {
                label: format!("Return to {} · {}", i.label(), i.candidate.short_id()),
                hint,
                command: Command::Focus(i.key().to_string()),
            });
        }
    });
    store.candidates.with(|list| {
        for c in list {
            out.push(Item {
                label: format!("Attach Host · {}", c.short_id()),
                hint: format!("pid {}", c.status.pid),
                command: Command::Attach(c.status.boot_id.clone()),
            });
        }
    });
    for (label, hint, command) in [
        ("Rescan projects and Hosts", String::new(), Command::Scan),
        (
            "Show Chat",
            "Esc".into(),
            Command::Stage(StageTab::Conversation),
        ),
        (
            "Show Tape",
            chrome.mod_key("T"),
            Command::Stage(StageTab::Tape),
        ),
        (
            "Show Context",
            format!("{} · mounts · memory · inbox", chrome.mod_key("I")),
            Command::Stage(StageTab::Context),
        ),
        (
            "Show Usage",
            "tokens · cost · limits".into(),
            Command::Stage(StageTab::Usage),
        ),
        ("Open settings", chrome.mod_key(","), Command::OpenSettings),
        (
            "Models",
            "Jev · System 1 · System 2".into(),
            Command::Models,
        ),
        (
            "Accounts",
            "Connect · Jev · Sign in".into(),
            Command::Accounts,
        ),
        ("Pools", "Routing · Fallback".into(), Command::Pools),
    ] {
        out.push(Item {
            label: label.into(),
            hint,
            command,
        });
    }
    if let Some(key) = store.focus.get()
        && !store
            .desktop
            .contains(&crate::desktop::Target::Diff(key.clone()))
    {
        out.push(Item {
            label: "Open Diff".into(),
            hint: format!("Changes  {}", chrome.mod_key("D")),
            command: Command::Diff(key),
        });
    }
    if let Some(project) = store.focused_project() {
        out.push(Item {
            label: "New workstream".into(),
            hint: project.display_name(),
            command: Command::NewWorkstream,
        });
    }
    out.push(Item {
        label: "Check for updates".into(),
        hint: store
            .update
            .with_untracked(|st| format!("{} · v{}", st.channel.as_str(), st.current_version)),
        command: Command::CheckUpdates,
    });
    let current = store.theme.get_untracked();
    for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
        if mode != current {
            out.push(Item {
                label: format!("Theme: {}", mode.label()),
                hint: format!("{} cycles", chrome.shift_mod_key("L")),
                command: Command::SetTheme(mode),
            });
        }
    }
    crate::desktop::island::method_items(store, &mut out);
    quick::agent_items(store, &mut out);
    if store.focused().is_none() && store.focused_project().is_none() {
        out.retain(|i| !matches!(i.command, Command::Stage(_)));
    }
    for item in &mut out {
        item.resolve(store);
    }
    out.sort_by_key(|item| item.command.section().0);
    out
}

/// Case-insensitive multi-word filter: every query word must appear.
pub fn filter(items: Vec<Item>, query: &str) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    items
        .into_iter()
        .filter(|item| {
            let key = match &item.command {
                Command::Work(work) => work.name.as_str(),
                Command::Files {path,..} if path.ends_with("/namespace") => "process namespace mounts capabilities",
                Command::Models => {
                    "login settings routing connections system1 system2 decision model deliberation"
                }
                Command::Quartermaster => {
                    "quartermaster q packages skills manuals cli fileserver mcp bridge llm drivers install /mnt/package"
                }
                Command::Memory => {
                    "memory mem notes recall search bm25 cjk continuity personal wiki /mnt/mem"
                }
                _ => "",
            };
            let hay = format!("{} {} {}", item.label, item.hint, key).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

pub(crate) fn run(store: Store, command: &Command) {
    if let Some(reason) = command.disabled(store) {
        store.toast.set(Some((reason.into(), false)));
        return;
    }
    dispatch(store, command, true);
}
fn dispatch(store: Store, command: &Command, from_palette: bool) {
    match command {
        Command::Window(id) => crate::desktop::restore(store, *id),
        Command::Decision(key, path, id) => {
            if let Some(att) = store
                .attention()
                .into_iter()
                .find(|a| &a.key == key && &a.agent == path && &a.request.id == id)
            {
                store.jump_to_yield(&att);
            }
        }
        Command::Agent(key, path) => store.reveal_process(key, path),
        Command::Work(choice) => crate::desktop::delegation::select_work(store, choice),
        Command::Files { boot, agent, path } => {
            let current = store
                .focused()
                .is_some_and(|i| i.key() == boot && i.agent_path() == *agent);
            if current
                && crate::desktop::scope::ScopeMatcher::for_store_untracked(store)
                    .matches_boot(boot)
            {
                if path.ends_with("/namespace") {
                    store.agent_resources(boot, agent);
                } else {
                    store.browse(boot.clone(), path.clone());
                }
            } else {
                store.toast.set(Some((
                    "Target changed. Open Quick Open again.".into(),
                    false,
                )));
            }
        }
        Command::StartProject(boot, key, dir) => {
            crate::desktop::delegation::dispatch::choose(store, boot, key, dir)
        }
        Command::ProjectHistory(key) => {
            let env = match store.new_environment() {
                Ok(env) => env,
                Err(reason) => {
                    store.toast.set(Some((reason, false)));
                    return;
                }
            };
            let Some(p) = store
                .projects
                .with_untracked(|ps| ps.iter().find(|p| &p.project_key == key).cloned())
            else {
                return;
            };
            if store.has_project_boot(&p.canonical_root_path) || !p.path_exists() {
                store
                    .toast
                    .set(Some(("Project changed. Reopen Quick Open.".into(), false)));
                return;
            }
            store.spawn_project_host_with_placement(
                p.canonical_root_path,
                crate::host_runner::LaunchMode::Fresh,
                crate::host_runner::Posture::Governed,
                vec![],
                None,
                Some(|s, boot| s.browse(boot, crate::desktop::HISTORY.into())),
                store.draft_placement(&env),
            );
        }
        Command::Independent => store.independent(None),
        Command::NewView => store.new_view(),
        Command::NewAgent => store.delegate(),
        Command::ToggleDesktop => store.toggle_desktop(),
        Command::AgentsMonitor => store.open_agents_monitor(),
        Command::InvokeDefinition(site, generation) => {
            crate::desktop::island::run_method(store, site, *generation);
            return;
        }
        Command::CreateDefinition | Command::EditDefinition => {
            if matches!(command, Command::CreateDefinition) {
                store
                    .desktop
                    .method_from
                    .set(Some(crate::desktop::island::Origin::new_command()));
            }
            store.palette_query.set(String::new());
            store.desktop.editing_method.set(true);
            return;
        }
        Command::InspectOrder => store.inspect_monitor_order(),
        Command::Quartermaster => store.open_quartermaster(),
        Command::Memory => store.open_memory(),
        Command::OpenProject => {
            if from_palette {
                store.settings_open.set(false);
            }
            store.pick_project();
        }
        Command::UnboundView => {
            store.settings_open.set(false);
            store.new_unbound_view();
        }
        Command::OpenMountPicker => {
            store.settings_open.set(false);
            store.open_mount_picker();
        }
        Command::OpenSettings => store.open_settings(),
        Command::Accounts => store.open_settings_tab(crate::state::SettingsTab::Accounts),
        Command::Pools => store.open_settings_tab(crate::state::SettingsTab::Pools),
        Command::Models => store.open_settings_tab(crate::state::SettingsTab::Routing),
        Command::CheckUpdates => {
            store.open_settings_tab(crate::state::SettingsTab::General);
            store.start_update_check(true);
        }
        Command::SelectProject(project_key) => {
            store.select_project(project_key);
            if store.choosing_boot.get_untracked().is_some() {
                return;
            }
        }
        Command::Focus(key) => {
            let choice = store.choosing_boot.get_untracked();
            if !store.instances.with_untracked(|list| {
                list.iter()
                    .any(|i| i.key() == key && choice.as_ref().is_none_or(|dir| i.belongs_to(dir)))
            }) {
                store.toast.set(Some(("Session unavailable".into(), false)));
                return;
            }
            store.select_instance(key);
            if choice.is_some() {
                store.persist_prefs();
            }
        }
        Command::Attach(boot) => {
            store.settings_open.set(false);
            let candidate = store
                .candidates
                .with_untracked(|l| l.iter().find(|c| &c.status.boot_id == boot).cloned());
            if let Some(candidate) = candidate {
                store.attach(candidate);
            }
        }
        Command::Scan => {
            if from_palette {
                store.settings_open.set(false);
            }
            store.scan();
            store.refresh_projects();
        }
        Command::Diff(boot) => store.open_tile(crate::desktop::Target::Diff(boot.clone()), false),
        Command::Stage(tab) => {
            store.settings_open.set(false);
            store.open_stage_tab(*tab);
        }
        Command::NewWorkstream => {
            store.settings_open.set(false);
            store.workstream_form_open.set(true);
        }
        Command::NextYield => store.cycle_and_jump_yield(),
        Command::ToggleMountFinder => {
            if let Some(key) = store.focus.get_untracked() {
                store.toggle_finder_mount(&key);
            }
        }
        Command::SetTheme(mode) => store.set_theme(*mode),
        Command::CopyAttach => store.copy_attach(),
        Command::Stop => store.interrupt(),
    }
    if from_palette {
        store.close_palette();
    }
}

pub(crate) fn move_highlight_index(current: usize, len: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let clamped = current.min(len - 1);
    match key {
        "ArrowDown" => Some((clamped + 1) % len),
        "ArrowUp" => Some(if clamped == 0 { len - 1 } else { clamped - 1 }),
        "Home" => Some(0),
        "End" => Some(len - 1),
        _ => None,
    }
}

// The visible list also contains UI-only commands and local completions.
// bind_input would install a second key handler over the automation subset.
fn picker_input(
    field: Input,
    combo: Option<ComboboxParts>,
    label: &'static str,
    query: Signal<String>,
    selected: Signal<usize>,
    count: impl Fn() -> usize + 'static,
    _close: impl Fn() + 'static,
) -> Input {
    let field = if let Some(cb) = combo {
        field
            .accessible(true)
            .role(AccessibilityRole::Combobox)
            .label(label)
            .element_ref(&cb.trigger_ref())
            .accessibility_controls(Some(cb.list_ref()))
            .accessibility_state(|| AccessibilityState {
                has_popup: true,
                expanded: Some(true),
                ..Default::default()
            })
            .on_change(move |value: &str| {
                selected.set(0);
                let _ = cb.set_query(value);
            })
    } else {
        field.on_change(move |value: &str| {
            selected.set(0);
            query.set(value.to_string());
        })
    };
    field.on_key_press(move |key: &str| match key {
        "ArrowDown" | "ArrowUp" | "Home" | "End" => {
            if let Some(next) = move_highlight_index(selected.get_untracked(), count(), key) {
                selected.set(next);
            }
        }
        _ => {}
    })
}

fn picker_list(empty: impl Fn() -> bool + 'static, message: &'static str) -> View {
    column().gap(px(0.)).child(when(empty, move || {
        view().px(px(10.)).py(px(8.)).child(small(message))
    }))
}

fn picker_panel() -> View {
    card()
        .w(px(650.))
        .gap(px(0.))
        .rounded(px(R_MD))
        .border_color(ink::line_strong)
        .shadow(floating())
}

mod mount_picker;
mod quick;
pub(crate) use mount_picker::register_mount_picker_controls;
pub use mount_picker::*;
pub use quick::render;

#[cfg(test)]
#[path = "palette/tests.rs"]
mod tests;
