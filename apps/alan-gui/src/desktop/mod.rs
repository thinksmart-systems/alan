//! A single scrollable surface. Only the selected tile owns the SDK composer
//! and keyboard controls. Other tiles are read-only projections of owner files.
mod layout;
mod surface;
use crate::model::MountChip;
use crate::state::{Instance, StageTab, Store};
pub(crate) use layout::Target;
use layout::{Board, Id};
use nsh_core::prelude::*;
use std::collections::HashMap;

#[derive(Default, Clone, PartialEq)]
struct Draft {
    text: String,
    mounts: Vec<MountChip>,
    stage: StageTab,
}

#[derive(Clone, Copy)]
pub(crate) struct Desktop {
    board: Signal<Board>,
    drafts: Signal<HashMap<Target, Draft>>,
    owner: Signal<Target>,
}

impl Desktop {
    pub fn new() -> Self {
        Self {
            board: signal(Board::default()),
            drafts: signal(HashMap::new()),
            owner: signal(Target::Home),
        }
    }
}

fn current(store: Store) -> Target {
    if let Some(i) = store.focused() {
        Target::Agent(i.key().into(), i.agent_path())
    } else if let Some(p) = store.selected_project.get() {
        Target::Project(p)
    } else {
        Target::Home
    }
}

pub(crate) fn install(store: Store) {
    let d = store.desktop;
    effect(move || {
        let next = current(store);
        let prev = d.owner.get_untracked();
        if next == prev {
            return;
        }
        let resolving = matches!((&prev,&next),(Target::Agent(a,p),Target::Agent(b,_)) if a==b && p=="/agent/root");
        if !resolving {
            let draft = Draft {
                text: store.draft.get_untracked(),
                mounts: store.mount_chips.get_untracked(),
                stage: store.stage_tab.get_untracked(),
            };
            let mut saved = None;
            d.drafts.update(|m| {
                if prev != Target::Home
                    && prev.boot().is_none_or(|key| {
                        store
                            .instances
                            .with_untracked(|list| list.iter().any(|i| i.key() == key))
                    })
                {
                    m.insert(prev.clone(), draft);
                }
                saved = m.remove(&next);
            });
            let draft = saved.unwrap_or_default();
            store.draft.set(draft.text);
            store.mount_chips.set(draft.mounts);
            if prev != Target::Home {
                store.stage_tab.set(draft.stage);
            }
            store.answer_draft.set(String::new());
            store.viewport_diff_file.set(None);
            store.viewport_tape_frame.set(None);
            store.fs_preview.set(None);
            store.fs_entries.set(vec![]);
            store.fs_path.set("/".into());
        }
        d.owner.set(next.clone());
        d.board.update(|b| {
            if resolving {
                for tile in &mut b.tiles {
                    if tile.target == prev {
                        tile.target = next.clone();
                    }
                }
                return;
            }
            let active = b.tiles.iter_mut().find(|t| Some(t.id) == b.active);
            if let Some(tile) = active {
                if tile.target == next {
                    return;
                }
                if let Target::Project(project) = &prev
                    && matches!(next, Target::Agent(..))
                    && store.selected_project.get_untracked().as_ref() == Some(project)
                    && tile.target == prev
                {
                    tile.target = next;
                    return;
                }
            }
            if next == Target::Home {
                b.active = None;
            } else {
                b.open(next, false);
            }
        });
    });
}

impl Store {
    pub(crate) fn recover_prompt(
        &self,
        key: String,
        agent: String,
        body: String,
        mounts: Vec<MountChip>,
    ) {
        let target = Target::Agent(key, agent);
        if current(*self) == target {
            self.draft.update(|d| {
                if d.is_empty() {
                    *d = body
                } else {
                    *d = format!("{body}\n{d}")
                }
            });
            if self.mount_chips.with_untracked(Vec::is_empty) {
                self.mount_chips.set(mounts);
            }
        } else {
            self.desktop.drafts.update(|m| {
                let d = m.entry(target).or_default();
                if d.text.is_empty() {
                    d.text = body;
                } else {
                    d.text = format!("{body}\n{}", d.text);
                }
                if d.mounts.is_empty() {
                    d.mounts = mounts;
                }
            });
        }
    }
    pub(crate) fn remove_boot(&self, key: &str) {
        self.desktop
            .drafts
            .update(|m| m.retain(|t, _| t.boot() != Some(key)));
        self.desktop.board.update(|b| {
            b.tiles.retain(|t| t.target.boot() != Some(key));
            if b.active.is_some_and(|id| b.tile(id).is_none()) {
                b.active = None;
            }
        });
    }
    pub(crate) fn open_tile(&self, target: Target, another: bool) {
        self.desktop.board.update(|b| {
            b.open(target, another);
        });
        self.activate_selected();
    }
    fn activate_selected(&self) {
        let d = self.desktop;
        self.settings_open.set(false);
        self.sidebar_open.set(false);
        let target = d
            .board
            .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()));
        match target {
            Some(Target::Agent(key, path)) => {
                if path == "/agent/root" {
                    self.select_instance(&key);
                } else {
                    self.focus_agent(&key, path);
                }
            }
            Some(Target::Project(key)) => self.select_project(&key),
            _ => self.go_home(),
        }
    }
    fn activate(&self, id: Id) {
        self.desktop.board.update(|b| b.select(id));
        self.activate_selected();
    }
    pub(crate) fn step(&self, dir: isize) {
        let next = self.desktop.board.with_untracked(|b| {
            let ids = b.visible().map(|t| t.id).collect::<Vec<_>>();
            if ids.is_empty() {
                return None;
            }
            let index = ids.iter().position(|id| Some(*id) == b.active).unwrap_or(0);
            Some(ids[(index as isize + dir).rem_euclid(ids.len() as isize) as usize])
        });
        if let Some(id) = next {
            self.activate(id);
        }
    }
    pub(crate) fn open_agent(&self, key: String, path: String, another: bool) {
        self.open_tile(Target::Agent(key, path), another);
    }
}

fn instance(store: Store, key: &str) -> Option<Instance> {
    store
        .instances
        .with(|list| list.iter().find(|i| i.key() == key).cloned())
}

pub(crate) fn window_commands(store: Store) -> Vec<(Id, String, bool)> {
    store.desktop.board.with(|b| {
        b.tiles
            .iter()
            .map(|tile| {
                (
                    tile.id,
                    surface::description(store, &tile.target),
                    tile.hidden,
                )
            })
            .collect()
    })
}

pub(crate) fn destination(store: Store, id: Id) -> Option<(String, String)> {
    store.desktop.board.with(|b| match &b.tile(id)?.target {
        Target::Agent(k, p) => Some((k.clone(), p.clone())),
        _ => None,
    })
}

pub(crate) fn restore(store: Store, id: Id) {
    store.activate(id)
}
