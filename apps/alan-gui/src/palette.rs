//! ⌘K command palette & ⌘M Host Mount picker.
//! Typed navigation and view actions only: never answers a request,
//! never evaluates shell text and never fakes an unsupported write.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::{
    MONO, body, caption, card, divider_h, ink, kbd, list_row, modal_chassis, path, row, small,
    sunken,
};
use crate::state::{DrawerTab, RackLayout, StageTab, Store};
use crate::tactile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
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
    ToggleRackLayout,
    ToggleRackBay,
    NextYield,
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
    let mut out = vec![
        Item {
            label: "Open project folder…".into(),
            hint: "⌘O".into(),
            command: Command::OpenProject,
        },
        Item {
            label: "New Scratchpad (--ephemeral)".into(),
            hint: "ephemeral".into(),
            command: Command::OpenScratchpad,
        },
        Item {
            label: "Attach Host Mount…".into(),
            hint: "⌘⇧M".into(),
            command: Command::OpenMountPicker,
        },
    ];
    if !store.attention().is_empty() {
        out.push(Item {
            label: "Jump to next Needs You yield".into(),
            hint: "⌘J".into(),
            command: Command::NextYield,
        });
    }
    store.projects.with(|list| {
        for p in list {
            let state = if let Some(inst) = store.instance_for_project(p) {
                if inst.is_tty() {
                    format!("tty · {}", inst.state_text())
                } else {
                    inst.state_text()
                }
            } else if store.is_starting_project(&p.canonical_root_path) {
                "starting…".into()
            } else {
                "idle".into()
            };
            out.push(Item {
                label: format!("Project · {}", p.display_name()),
                hint: state,
                command: Command::SelectProject(p.project_key.clone()),
            });
        }
    });
    store.instances.with(|list| {
        for i in list {
            let hint = if i.is_tty() {
                format!("tty · {}", i.state_text())
            } else {
                i.state_text()
            };
            out.push(Item {
                label: format!("Focus {}", i.label()),
                hint,
                command: Command::Focus(i.key().to_string()),
            });
        }
    });
    store.candidates.with(|list| {
        for c in list {
            out.push(Item {
                label: format!("Attach alan · {}", c.short_id()),
                hint: format!("tty · pid {}", c.status.pid),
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
        hint: "Esc".into(),
        command: Command::Stage(StageTab::Conversation),
    });
    out.push(Item {
        label: "Switch to Execution Tape".into(),
        hint: "⌘T".into(),
        command: Command::Stage(StageTab::Tape),
    });
    out.push(Item {
        label: "Switch to Changes / Diff".into(),
        hint: "⌘D".into(),
        command: Command::Stage(StageTab::Changes),
    });
    out.push(Item {
        label: "Toggle Right Inspector".into(),
        hint: "⌘\\".into(),
        command: Command::ToggleDrawer,
    });
    out.push(Item {
        label: "Switch Rack Layout: Top / Side".into(),
        hint: match store.rack_layout.get_untracked() {
            RackLayout::Top => "Top → Side".into(),
            RackLayout::Side => "Side → Top".into(),
        },
        command: Command::ToggleRackLayout,
    });
    out.push(Item {
        label: "Toggle Project Bay".into(),
        hint: "⌘E".into(),
        command: Command::ToggleRackBay,
    });
    out.push(Item {
        label: "Inspect Mounts & Inbox".into(),
        hint: "/mnt".into(),
        command: Command::OpenDrawer(DrawerTab::Mnt),
    });
    out.push(Item {
        label: "Inspect Namespace Files".into(),
        hint: "/fs".into(),
        command: Command::OpenDrawer(DrawerTab::Fs),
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

/// Case-insensitive multi-word filter: every query word must appear.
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
        Command::OpenDrawer(tab) => {
            store.settings_open.set(false);
            store.open_drawer(*tab);
        }
        Command::ToggleDrawer => {
            store.settings_open.set(false);
            store.toggle_drawer();
        }
        Command::ToggleRackLayout => {
            store.settings_open.set(false);
            store.toggle_rack_layout();
        }
        Command::ToggleRackBay => {
            store.settings_open.set(false);
            store.toggle_rack_bay();
        }
        Command::NextYield => store.cycle_and_jump_yield(),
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
    for local in collect_local_dir_completions(query, home.as_deref()) {
        push_unique(local);
    }

    filter_mount_candidates(all, query, home.as_deref())
}

pub fn render_mount_picker(store: Store) -> View {
    let visible = move || mount_candidates(store, &store.mount_picker_query.get());
    let attach_candidate = move |cand: MountCandidate| {
        store.add_mount_chip(cand.path, false);
        store.close_mount_picker();
    };
    let panel = card()
        .w(px(540.0))
        .rounded(px(4.0))
        .border_color(ink::line_strong())
        .shadow(modal_chassis())
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(8.0))
                .child(
                    text("MOUNT · RO")
                        .font_family(MONO)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::klein()),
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
                        .shadow(sunken())
                        .child(
                            input()
                                .placeholder(
                                    "Filter recent grants or type ~/path… (Enter attaches RO)",
                                )
                                .auto_focus(true)
                                .caret_color(ink::klein())
                                .value(move || store.mount_picker_query.get())
                                .on_change(move |v: &str| {
                                    store.mount_picker_query.set(v.to_string())
                                })
                                .on_key_press(move |key: &str| {
                                    if key == "Escape" {
                                        store.close_mount_picker();
                                    }
                                })
                                .on_submit(move |_: &str| {
                                    if let Some(first) = visible().into_iter().next() {
                                        attach_candidate(first);
                                    }
                                }),
                        ),
                )
                .child(kbd("Esc").cursor_pointer().on_press(move || {
                    store.close_mount_picker();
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
                            .child(small("No matching directories or saved grants"))
                    },
                ))
                .child(each(
                    visible,
                    |c: &MountCandidate| (c.path.clone(), c.source.clone()),
                    move |item, index| {
                        let cand = item.get();
                        let click_cand = cand.clone();
                        list_row(
                            move || index.get() == 0,
                            move || {
                                store.add_mount_chip(click_cand.path.clone(), false);
                                store.close_mount_picker();
                            },
                        )
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(body(cand.label).text_size(px(13.0)))
                        .child(path(cand.path.display().to_string()))
                        .child(view().flex_1())
                        .child(caption(cand.source))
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
            item("Toggle Right Inspector"),
            item("Scan projects & terminals"),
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
