//! ⌘K palette: typed navigation and view actions only. It never answers a
//! request, never evaluates shell text and never fakes an unsupported write.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::{
    body, caption, card, divider_h, ink, kbd, list_row, modal_chassis, row, small, sunken,
};
use crate::state::{StageTab, Store};
use crate::tactile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    OpenProject,
    OpenSettings,
    SelectProject(String),
    Focus(String),
    Attach(String),
    Scan,
    Stage(StageTab),
    ToggleXRay,
    ToggleMountFinder,
    ToggleTheme,
    ToggleStyle,
    ToggleSound,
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
    let mut out = vec![Item {
        label: "Open project folder…".into(),
        hint: "⌘O".into(),
        command: Command::OpenProject,
    }];
    store.projects.with(|list| {
        for p in list {
            let state = if store.instance_for_project(p).is_some() {
                "running"
            } else {
                "sleeping"
            };
            out.push(Item {
                label: format!("Project · {}", p.display_name()),
                hint: state.into(),
                command: Command::SelectProject(p.project_key.clone()),
            });
        }
    });
    store.instances.with(|list| {
        for i in list {
            out.push(Item {
                label: format!("Focus {}", i.label()),
                hint: i.state_text(),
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
        label: "Scan projects & terminals".into(),
        hint: "⌘R".into(),
        command: Command::Scan,
    });
    out.push(Item {
        label: "Switch to Chat".into(),
        hint: "stage".into(),
        command: Command::Stage(StageTab::Conversation),
    });
    out.push(Item {
        label: "Switch to Execution Tape".into(),
        hint: "⌘T".into(),
        command: Command::Stage(StageTab::Tape),
    });
    out.push(Item {
        label: "Toggle /proc & /mnt Inspector".into(),
        hint: "⌘\\".into(),
        command: Command::ToggleXRay,
    });
    out.push(Item {
        label: "Open Settings & Extensions".into(),
        hint: "⌘,".into(),
        command: Command::OpenSettings,
    });
    out.push(Item {
        label: match store.theme.get_untracked() {
            crate::state::ThemeMode::Light => "Switch to Field Black (Dark)".into(),
            crate::state::ThemeMode::Dark => "Switch to Field Silver (Light)".into(),
        },
        hint: "⌘⇧L".into(),
        command: Command::ToggleTheme,
    });
    out.push(Item {
        label: match store.style.get_untracked() {
            crate::state::StyleEdition::Field => "Switch to Swiss (SF Pro · Klein Blue)".into(),
            crate::state::StyleEdition::Swiss => "Switch to Field (SF Mono · Signal Orange)".into(),
        },
        hint: "style".into(),
        command: Command::ToggleStyle,
    });
    out.push(Item {
        label: if store.sound_enabled.get_untracked() {
            "Mute click sound".into()
        } else {
            "Enable click sound".into()
        },
        hint: "acoustics".into(),
        command: Command::ToggleSound,
    });
    if store.focused().is_some() {
        out.push(Item {
            label: "Mount or Unmount in Finder".into(),
            hint: "alan ns reify".into(),
            command: Command::ToggleMountFinder,
        });
        out.push(Item {
            label: "Copy alan attach command".into(),
            hint: "terminal handoff".into(),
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

/// Case-insensitive subsequence-free filter: every query word must appear.
pub fn filter(items: Vec<Item>, query: &str) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    items
        .into_iter()
        .filter(|item| {
            let hay = format!("{} {}", item.label, item.hint).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

fn run(store: Store, command: &Command) {
    match command {
        Command::OpenProject => {
            store.settings_open.set(false);
            store.pick_project();
        }
        Command::OpenSettings => store.open_settings(),
        Command::SelectProject(project_key) => store.select_project(project_key),
        Command::Focus(key) => store.select_instance(key),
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
        Command::ToggleXRay => {
            store.settings_open.set(false);
            store.xray_open.update(|open| *open = !*open);
        }
        Command::ToggleMountFinder => {
            if let Some(key) = store.focus.get_untracked() {
                store.toggle_finder_mount(&key);
            }
        }
        Command::ToggleTheme => store.toggle_theme(),
        Command::ToggleStyle => store.toggle_style(),
        Command::ToggleSound => store.toggle_sound(),
        Command::CopyAttach => store.copy_attach(),
        Command::Stop => store.interrupt(),
    }
    store.palette_open.set(false);
    store.palette_query.set(String::new());
}

pub fn render(store: Store) -> View {
    let visible = move || filter(items(store), &store.palette_query.get());
    let panel = card()
        .w(px(520.0))
        .rounded(px(4.0))
        .border_color(ink::line_strong())
        .shadow(modal_chassis())
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(ink::line())
                        .bg(ink::well())
                        .shadow(sunken())
                        .child(
                            input()
                                .placeholder("Jump to project, attach, or run a command…")
                                .auto_focus(true)
                                .caret_color(ink::klein())
                                .value(move || store.palette_query.get())
                                .on_change(move |v: &str| store.palette_query.set(v.to_string()))
                                .on_key_press(move |key: &str| {
                                    if key == "Escape" {
                                        store.palette_open.set(false);
                                        store.palette_query.set(String::new());
                                    }
                                })
                                .on_submit(move |_: &str| {
                                    if let Some(first) = visible().into_iter().next() {
                                        run(store, &first.command);
                                    }
                                }),
                        ),
                )
                .child(kbd("Esc").cursor_pointer().on_press(move || {
                    store.palette_open.set(false);
                    store.palette_query.set(String::new());
                })),
        )
        .child(divider_h())
        .child(
            view()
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
                    move |item, index| {
                        let command = item.get().command;
                        list_row(move || index.get() == 0, move || run(store, &command))
                            .flex_row()
                            .items_center()
                            .child(body(move || item.get().label).text_size(px(13.0)))
                            .child(view().flex_1())
                            .child(caption(move || item.get().hint))
                    },
                )),
        );
    tactile::reveal(panel, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            item("Toggle /proc & /mnt Inspector"),
            item("Scan projects & terminals"),
        ];
        assert_eq!(filter(list.clone(), "missing").len(), 0);
        assert_eq!(filter(list.clone(), "proc mnt").len(), 1);
        assert_eq!(filter(list, "projects").len(), 1);
    }
}
