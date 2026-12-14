//! ⌘K command palette & ⌘M Host Mount picker.
//! Typed navigation and view actions only: never answers a request,
//! never evaluates shell text and never fakes an unsupported write.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{AgentItem, ChangeSource, OffPageDescriptor, current_change_source};
use nsh_ui_sdk::{
    ComboboxParts, ComboboxPartsConfig, DialogParts, DialogPartsConfig, RovingOrientation,
    use_combobox_parts, use_dialog_parts, use_part, use_revealed_scope_unit,
};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::{DrawerTab, StageTab, Store, ThemeMode};
use crate::tactile;

fn guarded_control_for_command(command: &Command) -> Option<&'static str> {
    match command {
        Command::ToggleMountFinder => Some(ids::INSPECTOR_FINDER_MOUNT),
        _ => None,
    }
}

/// Registers Command Palette (`PALETTE_OPEN` + revealed `PALETTE_QUERY` combobox).
pub(crate) fn register_palette_controls(store: Store) {
    effect(move || {
        if !store.palette_open.get() && store.choosing_boot.get_untracked().is_some() {
            store.choosing_boot.set(None);
        }
    });
    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::PALETTE_OPEN,
            "Command Palette",
            store.palette_open,
            move |open| {
                if open {
                    store.mount_picker_open.set(false);
                    store.palette_open.set(true);
                } else {
                    store.palette_open.set(false);
                    store.palette_query.set(String::new());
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
        move || store.palette_open.get(),
        move || {
            let _ = use_combobox_parts(
                ComboboxPartsConfig::new(
                    ids::PALETTE_QUERY,
                    "Command Palette Query",
                    Vec::new(),
                    || None,
                    move |raw| {
                        let query = untracked(|| store.palette_query.try_get()).unwrap_or_default();
                        let visible = untracked(|| filter(items(store), &query));
                        let picked = visible
                            .into_iter()
                            .find(|item| format!("{:?}", item.command) == raw)
                            .or_else(|| {
                                untracked(|| items(store))
                                    .into_iter()
                                    .find(|item| format!("{:?}", item.command) == raw)
                            });
                        let Some(item) = picked else {
                            return Err(format!("unknown command `{raw}`"));
                        };
                        if let Some(guarded_id) = guarded_control_for_command(&item.command)
                            && !matches!(
                                current_change_source(),
                                Some(ChangeSource::Pointer | ChangeSource::Keyboard)
                            )
                        {
                            return Err(format!(
                                "command `{raw}` requires confirmation; invoke guarded control `{guarded_id}` instead"
                            ));
                        }
                        run(store, &item.command);
                        Ok(())
                    },
                )
                .items_fn(move || {
                    let query = untracked(|| store.palette_query.try_get()).unwrap_or_default();
                    untracked(|| filter(items(store), &query))
                        .into_iter()
                        .filter(|item| guarded_control_for_command(&item.command).is_none())
                        .map(|item| AgentItem::new(format!("{:?}", item.command), item.label))
                        .collect()
                })
                .query_fn(move || untracked(|| store.palette_query.try_get()).unwrap_or_default())
                .on_query_change(move |q| {
                    store.palette_query.set(q.to_string());
                    Ok(())
                })
                .open_fn(move || untracked(|| store.palette_open.try_get()).unwrap_or(false))
                .on_open_change(move |open| {
                    store.palette_open.set(open);
                    if !open {
                        store.palette_query.set(String::new());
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

/// Registers Host Mount Picker (`MOUNT_PICKER_OPEN` + revealed `MOUNT_PICKER_QUERY` combobox).
pub(crate) fn register_mount_picker_controls(store: Store) {
    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::MOUNT_PICKER_OPEN,
            "Host Mount Picker",
            store.mount_picker_open,
            move |open| {
                if open {
                    store.open_mount_picker();
                } else {
                    store.close_mount_picker();
                }
            },
        )
        .section("Mounts")
        .off_page(vec![
            OffPageDescriptor::new("combobox")
                .id(ids::MOUNT_PICKER_QUERY)
                .label("Host Mount Picker Query")
                .section("Mounts")
                .actions(["setQuery", "setValue", "select", "clear"]),
        ]),
    );

    use_revealed_scope_unit(
        move || store.mount_picker_open.get(),
        move || {
            let _ = use_combobox_parts(
                ComboboxPartsConfig::new(
                    ids::MOUNT_PICKER_QUERY,
                    "Host Mount Picker Query",
                    Vec::new(),
                    || None,
                    move |raw| {
                        let query =
                            untracked(|| store.mount_picker_query.try_get()).unwrap_or_default();
                        let candidates = untracked(|| mount_candidates(store, &query));
                        let path = candidates
                            .into_iter()
                            .find(|c| c.path.display().to_string() == raw)
                            .map(|c| c.path)
                            .unwrap_or_else(|| {
                                let home = std::env::var_os("HOME").map(PathBuf::from);
                                expand_tilde(raw, home.as_deref())
                            });
                        store.add_mount_chip(path, false);
                        store.close_mount_picker();
                        Ok(())
                    },
                )
                .items_fn(move || {
                    let query =
                        untracked(|| store.mount_picker_query.try_get()).unwrap_or_default();
                    untracked(|| mount_candidates(store, &query))
                        .into_iter()
                        .map(|c| AgentItem::new(c.path.display().to_string(), c.label))
                        .collect()
                })
                .query_fn(move || {
                    untracked(|| store.mount_picker_query.try_get()).unwrap_or_default()
                })
                .on_query_change(move |q| {
                    store.mount_picker_query.set(q.to_string());
                    Ok(())
                })
                .open_fn(move || untracked(|| store.mount_picker_open.try_get()).unwrap_or(false))
                .on_open_change(move |open| {
                    if open {
                        store.open_mount_picker();
                    } else {
                        store.close_mount_picker();
                    }
                    Ok(())
                })
                .orientation(RovingOrientation::Vertical)
                .section("Mounts")
                .reveal_by(ids::MOUNT_PICKER_OPEN, true),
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
    Namespace(String),
    NewView,
    NewAgent,
    Independent,
    AnotherView,

    ToggleDesktop,
    OpenProject,
    OpenScratchpad,
    OpenMountPicker,
    OpenSettings,
    SelectProject(String),
    Focus(String),
    Attach(String),
    Scan,
    Stage(StageTab),
    OpenDrawer(DrawerTab),
    ToggleDrawer,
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
    let mut out = vec![
        Item {
            label: "Show or restore desktop".into(),
            hint: "⌘0".into(),
            command: Command::ToggleDesktop,
        },
        Item {
            label: "Open Project…".into(),
            hint: "⌘O".into(),
            command: Command::OpenProject,
        },
        Item {
            label: "New".into(),
            hint: "Blank view · ⌘N".into(),
            command: Command::NewView,
        },
        Item {
            label: "New Quick Chat".into(),
            hint: "ephemeral".into(),
            command: Command::OpenScratchpad,
        },
        Item {
            label: "Mount Host Folder…".into(),
            hint: "⌘⇧M".into(),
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
    let mut presented = HashSet::new();
    for (id, label, hidden) in crate::desktop::window_commands(store) {
        let extra = if let Some((boot, path)) = crate::desktop::destination(store, id) {
            presented.insert((boot.clone(), path.clone()));
            store.instances.with(|list| {
                list.iter()
                    .find(|i| i.key() == boot)
                    .map(|i| format!("Agent · {}", i.agent_status(&path)))
                    .unwrap_or_else(|| "Agent · disconnected".into())
            })
        } else {
            "Window".to_owned()
        };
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
        for i in list.iter().filter(|i| i.link == crate::state::Link::Live) {
            if !store.palette_query.get().trim().is_empty()
                && i.snap_current()
                && crate::activity::fresh(i.snap.observed)
            {
                for work in &i.snap.work {
                    use crate::work::Destination;
                    let action = match &work.destination {
                        Destination::Focus { path, .. } => {
                            presented.insert((i.key().to_owned(), path.clone()));
                            format!("Focus Agent · {path} · {}", i.agent_status(path))
                        }
                        Destination::Resume(_) => "Resume…".into(),
                        Destination::Fork(_) => "Fork…".into(),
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
    if let Some(i) = store.focused() {
        let pid = i.agent_path();
        for (label, path) in [
            ("Namespace", "/".into()),
            ("Session history", crate::desktop::HISTORY.into()),
            ("Agent files", pid.clone()),
            (
                "Process namespace",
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
                command: Command::Namespace(path),
            });
        }
        desktop.push(Item {
            label: "New Agent".into(),
            hint: "Read-only background task".into(),
            command: Command::NewAgent,
        });
        desktop.push(Item {
            label: "New independent instance".into(),
            hint: "Governed".into(),
            command: Command::Independent,
        });
        desktop.push(Item {
            label: "Another view of this Agent".into(),
            hint: pid,
            command: Command::AnotherView,
        });
    }
    desktop.append(&mut out);
    let mut out = desktop;
    if !store.attention().is_empty() {
        out.push(Item {
            label: "Go to next decision waiting for you".into(),
            hint: "⌘J".into(),
            command: Command::NextYield,
        });
    }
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
            out.push(Item {
                label: format!("Go to {}", p.display_name()),
                hint: state,
                command: Command::SelectProject(p.project_key.clone()),
            });
        }
    });
    store.instances.with(|list| {
        for i in list {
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
                label: format!("Go to session {} · {}", i.label(), i.candidate.short_id()),
                hint,
                command: Command::Focus(i.key().to_string()),
            });
        }
    });
    store.candidates.with(|list| {
        for c in list {
            out.push(Item {
                label: format!("Attach alan · {}", c.short_id()),
                hint: format!("pid {}", c.status.pid),
                command: Command::Attach(c.status.boot_id.clone()),
            });
        }
    });
    out.push(Item {
        label: "Rescan projects and terminals".into(),
        hint: "⌘R".into(),
        command: Command::Scan,
    });
    out.push(Item {
        label: "Show Chat".into(),
        hint: "Esc".into(),
        command: Command::Stage(StageTab::Conversation),
    });
    out.push(Item {
        label: "Show Tape".into(),
        hint: "⌘T".into(),
        command: Command::Stage(StageTab::Tape),
    });
    out.push(Item {
        label: "Show Changes".into(),
        hint: "⌘D".into(),
        command: Command::Stage(StageTab::Changes),
    });
    out.push(Item {
        label: "Toggle Inspector".into(),
        hint: "⌘I".into(),
        command: Command::ToggleDrawer,
    });
    if let Some(project) = store.focused_project() {
        out.push(Item {
            label: "New workstream".into(),
            hint: project.display_name(),
            command: Command::NewWorkstream,
        });
    }
    out.push(Item {
        label: "Inspector: Context".into(),
        hint: "mounts · memory · inbox".into(),
        command: Command::OpenDrawer(DrawerTab::Mnt),
    });
    out.push(Item {
        label: "Inspector: Usage".into(),
        hint: "tokens · cost · limits".into(),
        command: Command::OpenDrawer(DrawerTab::Usage),
    });
    out.push(Item {
        label: "Open Settings".into(),
        hint: "⌘,".into(),
        command: Command::OpenSettings,
    });
    let current = store.theme.get_untracked();
    for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
        if mode != current {
            out.push(Item {
                label: format!("Theme: {}", mode.label()),
                hint: "⌘⇧L cycles".into(),
                command: Command::SetTheme(mode),
            });
        }
    }
    if store.focused().is_some() {
        out.push(Item {
            label: "Mount or unmount namespace in Finder".into(),
            hint: "alan ns reify".into(),
            command: Command::ToggleMountFinder,
        });
        out.push(Item {
            label: "Copy terminal attach command".into(),
            hint: "⌘⇧C".into(),
            command: Command::CopyAttach,
        });
        out.push(Item {
            label: "Stop the focused run".into(),
            hint: "⌘.".into(),
            command: Command::Stop,
        });
    }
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
                _ => "",
            };
            let hay = format!("{} {} {}", item.label, item.hint, key).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

fn run(store: Store, command: &Command) {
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
        Command::Namespace(path) => store.browse_active(path),
        Command::Independent => store.independent(None),
        Command::NewView => store.new_view(),
        Command::NewAgent => store.delegate(),
        Command::AnotherView => {
            if let Some(i) = store.focused() {
                store.open_agent(i.key().into(), i.agent_path(), true);
            }
        }
        Command::ToggleDesktop => store.toggle_desktop(),
        Command::OpenProject => {
            store.settings_open.set(false);
            store.pick_project();
        }
        Command::OpenScratchpad => {
            store.settings_open.set(false);
            store.open_scratchpad();
        }
        Command::OpenMountPicker => {
            store.settings_open.set(false);
            store.palette_open.set(false);
            store.palette_query.set(String::new());
            store.open_mount_picker();
            return;
        }
        Command::OpenSettings => store.open_settings(),
        Command::SelectProject(project_key) => {
            store.select_project(project_key);
            if store.choosing_boot.get_untracked().is_some() {
                return;
            }
        }
        Command::Focus(key) => {
            let dir = store.choosing_boot.get_untracked();
            if store.instances.with_untracked(|list| {
                list.iter()
                    .any(|i| i.key() == key && dir.as_ref().is_none_or(|d| i.belongs_to(d)))
            }) {
                store.select_instance(key);
                if dir.is_some() {
                    store.persist_prefs();
                }
            } else {
                store
                    .toast
                    .set(Some(("Session no longer available".into(), false)));
                return;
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
            store.settings_open.set(false);
            store.scan();
            store.refresh_projects();
        }
        Command::Stage(tab) => {
            store.settings_open.set(false);
            store.stage_tab.set(*tab);
        }
        Command::OpenDrawer(tab) => {
            store.settings_open.set(false);
            store.open_drawer(*tab);
        }
        Command::ToggleDrawer => {
            store.settings_open.set(false);
            store.toggle_drawer();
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
    store.palette_open.set(false);
    store.palette_query.set(String::new());
}

fn move_highlight_index(current: usize, len: usize, key: &str) -> Option<usize> {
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

pub fn render(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::PALETTE_OPEN);
    let combo = use_part::<ComboboxParts>(ids::PALETTE_QUERY);
    let visible = move || filter(items(store), &store.palette_query.get());
    let selected_idx = signal(0usize);
    effect(move || {
        let _ = store.palette_query.get();
        selected_idx.set(0);
    });
    let run_highlighted = move || {
        let list = visible();
        let idx = selected_idx.get_untracked();
        if let Some(item) = list.get(idx).or_else(|| list.first()) {
            run(store, &item.command);
        }
    };

    let esc_btn = if let Some(d) = &dialog {
        d.bind_close(kbd("Esc").cursor_pointer(), "Close Command Palette")
    } else {
        kbd("Esc").cursor_pointer().on_press(move || {
            store.palette_open.set(false);
            store.palette_query.set(String::new());
        })
    };

    let mut list_box = view()
        .flex()
        .flex_col()
        .p(px(5.0))
        .child(when(
            move || visible().is_empty(),
            || {
                view()
                    .px(px(10.0))
                    .py(px(8.0))
                    .child(small("No matching commands"))
            },
        ))
        .child(each(
            visible,
            |item: &Item| format!("{:?}", item.command),
            {
                let combo = combo.clone();
                move |item, index| {
                    let item_val = item.get();
                    let command = item_val.command;
                    let key = format!("{:?}", command);
                    let is_selected = move || {
                        let len = visible().len();
                        len > 0 && index.get() == selected_idx.get().min(len - 1)
                    };
                    let row_view = if let Some(cb) = &combo {
                        cb.bind_option(list_row_view(is_selected), key, item_val.label)
                    } else {
                        list_row(is_selected, move || run(store, &command))
                    };
                    row_view
                        .flex_row()
                        .items_center()
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.))
                                .child(body(move || item.get().label).truncate()),
                        )
                        .child(caption(move || item.get().hint))
                }
            },
        ));
    if let Some(cb) = &combo {
        list_box = cb.bind_list(list_box);
    }

    let mut panel = card()
        .w(px(560.0))
        .rounded(px(R_MD))
        .border_color(ink::line_strong())
        .shadow(crate::components::floating())
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .child(view().flex_1().py(px(4.0)).child({
                    let inp = input()
                        .text_size(px(crate::components::ts::TITLE))
                        .placeholder("Open windows, Agents, paths and commands")
                        .auto_focus(true)
                        .caret_color(ink::accent())
                        .value(move || store.palette_query.get())
                        .on_submit(move |_: &str| run_highlighted());
                    let combo_key = combo.clone();
                    let bound = if let Some(cb) = &combo {
                        cb.bind_input(inp)
                    } else {
                        inp.on_change(move |v: &str| store.palette_query.set(v.to_string()))
                    };
                    bound.on_key_press(move |key: &str| {
                        if let Some(next) =
                            move_highlight_index(selected_idx.get_untracked(), visible().len(), key)
                        {
                            selected_idx.set(next);
                        } else if key == "Enter" {
                            run_highlighted();
                            return;
                        } else if key == "Escape" {
                            store.palette_open.set(false);
                            store.palette_query.set(String::new());
                            return;
                        }
                        if let Some(cb) = &combo_key {
                            let _ = cb.handle_input_key(key);
                        }
                    })
                }))
                .child(esc_btn),
        )
        .child(divider_h())
        .child(scroll().max_h(px(452.)).child(list_box));
    if let Some(d) = &dialog {
        (panel, _) = d.bind_content(panel);
    }
    tactile::reveal(panel, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountCandidate {
    pub path: PathBuf,
    pub label: String,
    pub source: String,
}

pub fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~"
        && let Some(h) = home
    {
        return h.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(h) = home
    {
        return h.join(rest);
    }
    PathBuf::from(trimmed)
}

fn dir_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn collect_local_dir_completions(raw_query: &str, home: Option<&Path>) -> Vec<MountCandidate> {
    let trimmed = raw_query.trim();
    let looks_like_path =
        trimmed.starts_with('/') || trimmed.starts_with('~') || trimmed.starts_with('.');
    let mut out = Vec::new();
    if looks_like_path {
        let expanded = expand_tilde(trimmed, home);
        if expanded.is_dir() {
            out.push(MountCandidate {
                path: expanded.clone(),
                label: dir_label(&expanded),
                source: "dir".into(),
            });
        }
        let (parent, prefix) = if expanded.is_dir() && trimmed.ends_with('/') {
            (expanded.as_path(), "")
        } else {
            let p = expanded.parent().unwrap_or_else(|| Path::new("/"));
            let pref = expanded.file_name().and_then(|s| s.to_str()).unwrap_or("");
            (p, pref)
        };
        if let Ok(entries) = std::fs::read_dir(parent) {
            let pref_lower = prefix.to_ascii_lowercase();
            let mut subdirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .filter(|p| {
                    let name = dir_label(p);
                    if !pref_lower.starts_with('.') && name.starts_with('.') {
                        return false;
                    }
                    pref_lower.is_empty() || name.to_ascii_lowercase().starts_with(&pref_lower)
                })
                .collect();
            subdirs.sort();
            for sub in subdirs.into_iter().take(16) {
                out.push(MountCandidate {
                    label: dir_label(&sub),
                    path: sub,
                    source: "local".into(),
                });
            }
        }
    } else if let Some(h) = home
        && let Ok(entries) = std::fs::read_dir(h)
    {
        let mut subdirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !dir_label(p).starts_with('.'))
            .collect();
        subdirs.sort();
        for sub in subdirs.into_iter().take(16) {
            out.push(MountCandidate {
                label: dir_label(&sub),
                path: sub,
                source: "home".into(),
            });
        }
    }
    out
}

pub fn filter_mount_candidates(
    candidates: Vec<MountCandidate>,
    query: &str,
    home: Option<&Path>,
) -> Vec<MountCandidate> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return candidates.into_iter().take(14).collect();
    }
    let expanded = expand_tilde(trimmed, home)
        .to_string_lossy()
        .to_ascii_lowercase();
    let words: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();
    candidates
        .into_iter()
        .filter(|c| {
            let path_l = c.path.to_string_lossy().to_ascii_lowercase();
            let hay = format!("{} {} {}", c.label.to_ascii_lowercase(), path_l, c.source);
            words.iter().all(|w| hay.contains(w)) || path_l.contains(&expanded)
        })
        .take(14)
        .collect()
}

pub fn mount_candidates(store: Store, query: &str) -> Vec<MountCandidate> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let local = collect_local_dir_completions(query, home.as_deref());
    mount_candidates_with_local(store, query, &local)
}

fn mount_candidates_with_local(
    store: Store,
    query: &str,
    local_dirs: &[MountCandidate],
) -> Vec<MountCandidate> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut all = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |cand: MountCandidate| {
        if seen.insert(cand.path.clone()) {
            all.push(cand);
        }
    };

    store.saved_grants.with(|grants| {
        for grant in grants.iter().filter(|g| !g.revoked) {
            push_unique(MountCandidate {
                label: grant.label.clone(),
                path: grant.canonical_path.clone(),
                source: format!(
                    "grant · {}",
                    if grant.is_read_write() { "rw" } else { "ro" }
                ),
            });
        }
    });
    store.recent_mount_grants.with(|recent| {
        for raw in recent {
            let p = PathBuf::from(raw);
            push_unique(MountCandidate {
                label: dir_label(&p),
                path: p,
                source: "recent".into(),
            });
        }
    });
    store.projects.with(|projects| {
        for proj in projects {
            push_unique(MountCandidate {
                label: proj.display_name(),
                path: proj.canonical_root_path.clone(),
                source: "project".into(),
            });
        }
    });
    for local in local_dirs {
        push_unique(local.clone());
    }

    filter_mount_candidates(all, query, home.as_deref())
}

pub fn render_mount_picker(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::MOUNT_PICKER_OPEN);
    let combo = use_part::<ComboboxParts>(ids::MOUNT_PICKER_QUERY);
    let local_dirs: Signal<Vec<MountCandidate>> = signal(Vec::new());
    let scan_gen = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let selected_idx = signal(0usize);
    {
        let scan_gen = scan_gen.clone();
        effect(move || {
            let query = store.mount_picker_query.get();
            selected_idx.set(0);
            let next_gen = scan_gen.get().wrapping_add(1);
            scan_gen.set(next_gen);
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let found = collect_local_dir_completions(&query, home.as_deref());
                let _ = tx.send(found);
            });
            let scan_gen_done = scan_gen.clone();
            spawn(async move {
                if let Ok(found) = rx.await
                    && scan_gen_done.get() == next_gen
                {
                    let _ = local_dirs.try_set(found);
                }
            });
        });
    }
    let visible = move || {
        let query = store.mount_picker_query.get();
        local_dirs.with(|dirs| mount_candidates_with_local(store, &query, dirs))
    };
    let attach_candidate = move |cand: MountCandidate| {
        store.add_mount_chip(cand.path, false);
        store.close_mount_picker();
    };
    let attach_highlighted = move || {
        let list = visible();
        let idx = selected_idx.get_untracked();
        if let Some(cand) = list.get(idx).or_else(|| list.first()).cloned() {
            attach_candidate(cand);
        }
    };

    let esc_btn = if let Some(d) = &dialog {
        d.bind_close(kbd("Esc").cursor_pointer(), "Close Mount Picker")
    } else {
        kbd("Esc").cursor_pointer().on_press(move || {
            store.close_mount_picker();
        })
    };

    let mut list_box = view()
        .flex()
        .flex_col()
        .p(px(5.0))
        .child(when(
            move || visible().is_empty(),
            || {
                view()
                    .px(px(10.0))
                    .py(px(8.0))
                    .child(small("No matching directories or saved grants"))
            },
        ))
        .child(each(
            visible,
            |c: &MountCandidate| (c.path.clone(), c.source.clone()),
            {
                let combo = combo.clone();
                move |item, index| {
                    let cand = item.get();
                    let click_cand = cand.clone();
                    let key = cand.path.display().to_string();
                    let is_selected = move || {
                        let len = visible().len();
                        len > 0 && index.get() == selected_idx.get().min(len - 1)
                    };
                    let row_view = if let Some(cb) = &combo {
                        cb.bind_option(list_row_view(is_selected), key, cand.label.clone())
                    } else {
                        list_row(is_selected, move || {
                            store.add_mount_chip(click_cand.path.clone(), false);
                            store.close_mount_picker();
                        })
                    };
                    row_view
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(body(cand.label).text_size(px(13.0)))
                        .child(path(cand.path.display().to_string()))
                        .child(view().flex_1())
                        .child(caption(cand.source))
                }
            },
        ));
    if let Some(cb) = &combo {
        list_box = cb.bind_list(list_box);
    }

    let mut panel = card()
        .w(px(540.0))
        .rounded(px(4.0))
        .border_color(ink::line_strong())
        .shadow(crate::components::floating())
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(8.0))
                .child(
                    text("Mount · RO")
                        .font_family(MONO)
                        .text_size(px(ts::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::accent()),
                )
                .child(
                    view()
                        .flex_1()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(ink::line())
                        .bg(ink::well())
                        .child({
                            let inp = input()
                                .placeholder(
                                    "Filter recent grants or type ~/path… (Enter attaches RO)",
                                )
                                .auto_focus(true)
                                .caret_color(ink::accent())
                                .value(move || store.mount_picker_query.get())
                                .on_submit(move |_: &str| attach_highlighted());
                            let combo_key = combo.clone();
                            let bound = if let Some(cb) = &combo {
                                cb.bind_input(inp)
                            } else {
                                inp.on_change(move |v: &str| {
                                    store.mount_picker_query.set(v.to_string())
                                })
                            };
                            bound.on_key_press(move |key: &str| {
                                if let Some(next) = move_highlight_index(
                                    selected_idx.get_untracked(),
                                    visible().len(),
                                    key,
                                ) {
                                    selected_idx.set(next);
                                } else if key == "Enter" {
                                    attach_highlighted();
                                    return;
                                } else if key == "Escape" {
                                    store.close_mount_picker();
                                    return;
                                }
                                if let Some(cb) = &combo_key {
                                    let _ = cb.handle_input_key(key);
                                }
                            })
                        }),
                )
                .child(esc_btn),
        )
        .child(divider_h())
        .child(list_box);
    if let Some(d) = &dialog {
        (panel, _) = d.bind_content(panel);
    }
    tactile::reveal(panel, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_highlight_index_navigates_arrows_home_and_end() {
        assert_eq!(move_highlight_index(0, 0, "ArrowDown"), None);
        assert_eq!(move_highlight_index(0, 3, "ArrowDown"), Some(1));
        assert_eq!(move_highlight_index(2, 3, "ArrowDown"), Some(0));
        assert_eq!(move_highlight_index(0, 3, "ArrowUp"), Some(2));
        assert_eq!(move_highlight_index(2, 3, "Home"), Some(0));
        assert_eq!(move_highlight_index(0, 3, "End"), Some(2));
        assert_eq!(move_highlight_index(1, 3, "Escape"), None);
    }

    #[test]
    fn background_process_reveal_reuses_the_tile_and_refuses_a_stale_choice() {
        use crate::agent_bridge::tests::mock_live_instance;
        use nsh_ui_sdk::AgentCoreHarness;
        let (mut harness, store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            (view(), store)
        });
        harness.with_agent(move |_| {
            let mut i = mock_live_instance("first", "/agent/8", "/agent/8");
            let mut other = mock_live_instance("second", "/agent/8", "/agent/8");
            let child = crate::model::ProcessNode {
                pid: 33,
                agent_path: "/agent/33".into(),
                parent_pid: Some(8),
                title: "background".into(),
                status: "running".into(),
                isolation: String::new(),
            };
            i.snap.processes.push(child.clone());
            other.snap.processes.push(child);
            store.instances.set(vec![i, other]);
            store.open_agent("first".into(), "/agent/8".into(), false);
            let find = |boot: &str| {
                items(store)
                    .into_iter()
                    .find(|item| {
                        matches!(&item.command,
                Command::Agent(k, p) if k == boot && p == "/agent/33")
                    })
                    .unwrap()
                    .command
            };
            let active = store.focus_view();
            run(store, &Command::ToggleDesktop);
            assert_eq!(store.focus_view()["kind"], "overview");
            assert_eq!(store.focused().unwrap().key(), "first");
            store.toggle_desktop();
            assert_eq!(store.focus_view(), active);
            let stale = find("second");
            let live = find("first");
            assert_eq!(crate::desktop::window_commands(store).len(), 1);
            assert_eq!(store.focused().unwrap().agent_path(), "/agent/8");
            run(store, &live);
            assert_eq!(store.focused().unwrap().agent_path(), "/agent/33");
            store.reveal_process("first", "/agent/33");
            assert_eq!(crate::desktop::window_commands(store).len(), 2);
            store
                .instances
                .update(|list| list[1].snap.processes[0].status = "exited".into());
            run(store, &stale);
            assert_eq!(store.focus.get_untracked().as_deref(), Some("first"));
            assert_eq!(crate::desktop::window_commands(store).len(), 2);
            assert!(matches!(store.toast.get_untracked(), Some((_, false))));
        });
    }

    #[test]
    fn directory_selection_requires_a_boot_and_rejects_a_disappearing_choice() {
        use crate::agent_bridge::tests::mock_live_instance;
        use crate::cli_bridge::ProjectRecordDto;
        use nsh_ui_sdk::AgentCoreHarness;
        let (mut harness, store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            (view(), store)
        });
        harness.with_agent(move |_| {
            let root = PathBuf::from("/fixture/same");
            let project = ProjectRecordDto {
                project_key: "project".into(),
                canonical_root_path: root.clone(),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: vec![],
            };
            let make = |key| {
                let mut i = mock_live_instance(key, "/agent/8", "/agent/8");
                i.project_dir = Some(root.clone());
                i
            };
            let mut chat = make("ephemeral");
            chat.ephemeral = true;
            chat.project_dir = None;
            assert!(filter(items(store), "new workstream").is_empty());
            store.projects.set(vec![project.clone()]);
            store.selected_project.set(Some("project".into()));
            store.quick("new workstream");
            let choices = filter(items(store), &store.palette_query.get_untracked());
            assert_eq!(choices.len(), 1);
            run(store, &choices[0].command);
            assert!(store.workstream_form_open.get_untracked());
            assert!(!store.palette_open.get_untracked());
            crate::handle_escape(store);
            assert!(!store.workstream_form_open.get_untracked());
            store.selected_project.set(None);
            store
                .instances
                .set(vec![make("boot-one"), make("boot-two"), chat]);
            store.focus.set(Some("boot-two".into()));
            assert_eq!(
                store.instance_for_project(&project).unwrap().key(),
                "boot-two"
            );
            store.focus.set(None);
            store.draft.set("keep".into());
            assert!(store.instance_for_project(&project).is_none());
            run(store, &Command::SelectProject("project".into()));
            assert!(store.palette_open.get_untracked());
            let choices = items(store);
            assert_eq!(choices.len(), 2);
            assert!(choices[1].label.contains("boot-two"));
            assert!(
                store
                    .submit_confirmed(
                        crate::state::ConfirmedSubmitTarget::Project {
                            project_key: "project".into()
                        },
                        "hello".into(),
                        false,
                        vec![]
                    )
                    .is_err()
            );
            store.instances.update(|rows| {
                rows.remove(1);
            });
            run(store, &choices[1].command);
            assert_eq!(store.focus.get_untracked(), None);
            assert_eq!(store.draft.get_untracked(), "keep");
            assert_eq!(
                store.instance_for_project(&project).unwrap().key(),
                "boot-one"
            );
        });
    }

    fn item(label: &str) -> Item {
        Item {
            label: label.into(),
            hint: String::new(),
            command: Command::Scan,
        }
    }

    #[test]
    fn filter_matches_all_words_case_insensitively() {
        let list = vec![
            item("Toggle Right Inspector"),
            item("Rescan projects and terminals"),
        ];
        assert_eq!(filter(list.clone(), "missing").len(), 0);
        assert_eq!(filter(list.clone(), "right inspector").len(), 1);
        assert_eq!(filter(list, "projects").len(), 1);
    }

    #[test]
    fn tilde_expansion_and_mount_candidate_filtering_work() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            expand_tilde("~", Some(home)),
            PathBuf::from("/Users/tester")
        );
        assert_eq!(
            expand_tilde("~/dev/alan", Some(home)),
            PathBuf::from("/Users/tester/dev/alan")
        );
        assert_eq!(
            expand_tilde("/tmp/work", Some(home)),
            PathBuf::from("/tmp/work")
        );

        let cands = vec![
            MountCandidate {
                path: PathBuf::from("/Users/tester/dev/alan"),
                label: "alan".into(),
                source: "recent".into(),
            },
            MountCandidate {
                path: PathBuf::from("/Users/tester/notes"),
                label: "notes".into(),
                source: "home".into(),
            },
        ];
        let matched = filter_mount_candidates(cands.clone(), "~/dev/al", Some(home));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].label, "alan");

        let by_word = filter_mount_candidates(cands, "notes", Some(home));
        assert_eq!(by_word.len(), 1);
        assert_eq!(by_word[0].label, "notes");
    }
}
