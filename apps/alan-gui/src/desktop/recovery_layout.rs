//! Only an already attached, freshly observed Process can replace a recovery card.
//! Saved hints never open a Host, restore grants or establish a project binding.
use super::{
    Instance, PageContent, Store, Target,
    layout::{Board, Id},
};
use crate::{
    session_restore::RestoreSlotStatus,
    session_snapshot::{Neighbor, RestoreLayout, RestoreSlot, SessionSnapshot, SlotView},
    state::{Link, StageTab, spawn_detached},
};
use nsh_ui_sdk::AgentChoice;
use std::path::Path;

fn file_grant<'a>(i: &'a Instance, path: &str) -> Option<&'a str> {
    if !path.starts_with("/mnt/") || path.split('/').any(|s| matches!(s, "." | "..")) {
        return None;
    }
    let mut grants = i
        .snap
        .grant_items
        .iter()
        .filter(|g| {
            g.namespace_path.starts_with("/mnt/") && Path::new(path).starts_with(&g.namespace_path)
        })
        .map(|g| g.id.as_str());
    grants.next().filter(|_| grants.next().is_none())
}

impl Board {
    fn insert_saved(&mut self, from: Option<Id>, target: Target, width: u16) -> Option<Id> {
        // A view already opened by the user takes precedence over late recovery.
        if self.overview || self.tiles.iter().any(|t| t.target == target) {
            return None;
        }
        let active = self.active;
        let id = self.open_from(from, target, false);
        self.active = active;
        self.tiles.iter_mut().find(|t| t.id == id)?.width = Some(f32::from(width));
        Some(id)
    }
}

impl Store {
    // A saved project name is a display hint only. It cannot restore a
    // project binding, work ownership or a mount grant.
    pub(super) fn agent_project_label(&self, boot: &str, path: &str) -> Option<String> {
        use crate::host_runner::project_label;
        let live = self.scoped_workstreams.with(|list| {
            let (_, _, dir, _) = list.iter().find(|(b, a, _, _)| b == boot && a == path)?;
            Some(project_label(dir))
        });
        live.or_else(|| {
            self.restore_slots.with(|slots| {
                slots.values().find_map(|e| {
                    let v = e.slot.meta.view.as_ref()?;
                    (e.status == RestoreSlotStatus::Reconnected
                        && v.boot == boot
                        && v.agent == path)
                        .then(|| project_label(&e.slot.meta.project_dir))
                })
            })
        })
    }

    pub(crate) fn request_dismiss_slot(&self, slot: &str, fresh: bool) {
        let empty = self.restore_slots.with_untracked(|m| {
            m.get(slot)
                .is_none_or(|e| e.slot.draft_text.trim().is_empty())
        });
        let store = *self;
        let id = slot.to_owned();
        let close = move || {
            if !store.desktop.contains(&Target::RestoringSlot(id.clone())) {
                return;
            }
            if fresh {
                store.start_fresh_from_restore_slot(&id);
            } else {
                store.dismiss_restore_slot(&id);
            }
        };
        if empty {
            close();
        } else {
            self.request_confirm(
                "Discard unsent draft?",
                "Copy the draft to a new chat first if you want to keep it.",
                "Discard",
                close,
            );
        }
    }

    pub(crate) fn copy_recovery_draft(&self, body: String) {
        self.recover_blank(body);
        self.desktop.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| Some(t.id) == b.active) {
                t.recovery_copy = true;
            }
        });
    }

    pub(crate) fn copied_drafts(&self) -> Vec<String> {
        self.desktop.board.with_untracked(|b| {
            self.desktop.blank_text.with_untracked(|texts| {
                b.tiles
                    .iter()
                    .filter(|t| t.recovery_copy && matches!(t.target, Target::Blank(_)))
                    .filter_map(|t| texts.get(&t.id))
                    .filter(|text| !text.trim().is_empty())
                    .cloned()
                    .collect()
            })
        })
    }

    pub(crate) fn session_layout(&self) -> RestoreLayout {
        self.desktop.board.with_untracked(|b| RestoreLayout {
            monitor: b
                .tiles
                .iter()
                .find(|t| t.target == Target::Monitor)
                .map(|t| {
                    (
                        t.width.unwrap_or_else(|| b.width(t)).round() as u16,
                        t.hidden,
                    )
                }),
            monitor_index: b.tiles.iter().position(|t| t.target == Target::Monitor),
            offset: self.desktop.scroll_x.get_untracked().round() as u32,
        })
    }

    pub(crate) fn session_view(&self, i: &Instance, agent: &str) -> Option<SlotView> {
        let key = i.key().to_string();
        self.desktop.board.with_untracked(|b| {
            let target = Target::Agent(key.clone(), agent.to_string());
            let position = b
                .tiles
                .iter()
                .position(|t| !t.hidden && t.target == target)?;
            let width =
                |t: &super::layout::Tile| t.width.unwrap_or_else(|| b.width(t)).round() as u16;
            let mut v = SlotView {
                position,
                focused: None,
                width: width(&b.tiles[position]),
                boot: key.clone(),
                agent: agent.to_string(),
                file: None,
                diff: None,
            };
            if i.agent_path() == agent {
                let offset = self.desktop.scroll_x.get_untracked().round() as u32;
                v.focused = match &b.active.and_then(|id| b.tile(id)).map(|t| &t.target) {
                    Some(Target::Namespace(k)) if k == &key => Some(Neighbor::File(offset)),
                    Some(Target::Diff(k)) if k == &key => Some(Neighbor::Diff(offset)),
                    _ => None,
                };
                let diff = Target::Diff(key.clone());
                v.diff = b.visible().find(|t| t.target == diff).map(width);
                v.file = self.desktop.pages.with_untracked(|pages| {
                    let page = pages.get(&key)?;
                    let (id, source) = page.source.as_ref()?;
                    if *id != b.tiles[position].id || source != &target {
                        return None;
                    }
                    let PageContent::File(file) = &page.content else {
                        return None;
                    };
                    let grant = file_grant(i, &file.path)?;
                    let files = Target::Namespace(key.clone());
                    let t = b.visible().find(|t| t.target == files)?;
                    Some((width(t), file.path.clone(), grant.to_string()))
                });
            }
            Some(v)
        })
    }

    pub(crate) fn refresh_recovery_view(
        &self,
        slot: &mut RestoreSlot,
        instances: &[Instance],
    ) -> Option<bool> {
        let card = Target::RestoringSlot(slot.id.clone());
        if let Some(v) = slot.meta.view.as_mut() {
            if self.restore_slots.with_untracked(|m| {
                m.get(&slot.id)
                    .is_some_and(|e| e.status == RestoreSlotStatus::Reconnected)
            }) {
                // The draft was handed to this Agent. Never resurrect the original
                // text after a send, detach or loss of the observed instance.
                let i = instances.iter().find(|i| i.key() == v.boot)?;
                let active = self.focus.get_untracked().as_deref() == Some(i.key())
                    && i.agent_path() == v.agent;
                (slot.draft_text, slot.meta.stage_tab) = self.draft_and_stage_for_agent(
                    i.key(),
                    &v.agent,
                    v.agent == i.snap.root_agent,
                    self.stage_tab.get_untracked().to_wire(),
                );
                slot.meta.view = self.session_view(i, &v.agent);
                return Some(active);
            }
            self.desktop.board.with_untracked(|b| {
                if let Some((p, t)) = b.tiles.iter().enumerate().find(|(_, t)| t.target == card) {
                    v.position = p;
                    v.width = t.width.unwrap_or_else(|| b.width(t)).round() as u16;
                }
            });
        }
        Some(self.active_target() == Some(card))
    }

    pub(crate) fn restore_monitor_layout(&self, layout: &RestoreLayout) {
        if let Some((width, hidden)) = layout.monitor {
            self.desktop.board.update(|b| {
                if let Some(id) = b.insert_saved(None, Target::Monitor, width)
                    && hidden
                {
                    b.dismiss(id, false);
                }
            });
        }
    }

    pub(crate) fn restore_card_layout(&self, snapshot: &SessionSnapshot) {
        self.desktop.board.update(|b| {
            let mut saved = std::collections::HashMap::new();
            for slot in &snapshot.slots {
                if let Some(v) = &slot.meta.view {
                    saved.insert(Target::RestoringSlot(slot.id.clone()), v);
                }
            }
            for t in &mut b.tiles {
                if let Some(v) = saved.get(&t.target) {
                    t.width = Some(v.width.into());
                }
            }
            // Diff and Files rejoin their Agent after this first pass.
            b.tiles.sort_by_cached_key(|t| match t.target {
                Target::Monitor => snapshot.layout.monitor_index.unwrap_or(0),
                _ => saved.get(&t.target).map_or(usize::MAX, |v| v.position),
            });
        });
        self.desktop.scroll_to(snapshot.layout.offset as f32);
    }

    pub(crate) fn reconnect_session_views(&self, key: &str) {
        if self.quitting.get_untracked()
            || self.restore_slots.with_untracked(|m| m.is_empty())
            || self.desktop_shortcuts_blocked()
            || self.desktop.monitor_return.with_untracked(Option::is_some)
            || !matches!(
                self.desktop.scope.get_untracked(),
                super::scope::NamespaceScope::All
            )
        {
            return;
        }
        let ready = self.restore_slots.with_untracked(|m| {
            m.values()
                .filter_map(|entry| {
                    let v = entry.slot.meta.view.as_ref()?;
                    (entry.status != RestoreSlotStatus::Reconnected && v.boot == key)
                        .then(|| entry.slot.clone())
                })
                .collect::<Vec<_>>()
        });
        let mut focus = None;
        for slot in ready {
            let Some(v) = &slot.meta.view else {
                continue;
            };
            let valid = self.instances.with_untracked(|list| {
                list.iter().any(|i| {
                    i.key() == key
                        && i.candidate.is_canonical()
                        && i.link == Link::Live
                        && i.snap_current()
                        && !i.ephemeral
                        && crate::activity::fresh(i.snap.observed)
                        && i.snap
                            .processes
                            .iter()
                            .any(|p| p.status == "running" && p.agent_path == v.agent)
                })
            });
            if !valid || self.is_ephemeral_scoped_agent(key, &v.agent) {
                continue;
            }
            let target = Target::Agent(v.boot.clone(), v.agent.clone());
            let card = Target::RestoringSlot(slot.id.clone());
            let mut restored = None;
            self.desktop.board.update(|b| {
                let Some(id) = b.visible().find(|t| t.target == card).map(|t| t.id) else {
                    return;
                };
                let active = b.active == Some(id);
                let Some(agent) = b.insert_saved(Some(id), target.clone(), v.width) else {
                    return;
                };
                b.dismiss(id, true);
                let diff = v
                    .diff
                    .and_then(|w| b.insert_saved(Some(agent), Target::Diff(key.into()), w));
                restored = Some((agent, active, diff));
            });
            let Some((agent, active, diff)) = restored else {
                continue;
            };
            self.restore_slots.update(|m| {
                if let Some(e) = m.get_mut(&slot.id) {
                    e.status = RestoreSlotStatus::Reconnected;
                }
            });
            let stage = StageTab::from_wire(&slot.meta.stage_tab).unwrap_or_default();
            self.set_target_stage(target.clone(), stage);
            self.restore_draft(target, slot.draft_text, vec![]);
            if active {
                focus = Some((agent, stage, diff, v.focused));
            }
            self.reconnect_file(agent, v);
        }
        // Switching Agent resets observation timestamps. Check all siblings first.
        if let Some((agent, stage, diff, focused)) = focus {
            self.activate(agent);
            self.stage_tab.set(stage);
            if let (Some(id), Some(Neighbor::Diff(x))) = (diff, focused) {
                self.desktop.board.update(|b| b.select(id));
                self.desktop.scroll_to(x as f32);
            }
        }
    }

    fn reconnect_file(&self, id: Id, view: &SlotView) {
        let Some((width, path, grant)) = view.file.clone() else {
            return;
        };
        let focused = view.focused;
        let d = self.desktop;
        let original_x = d.scroll_x.get_untracked();
        let store = *self;
        let (key, agent) = (view.boot.clone(), view.agent.clone());
        let allowed = self.reference_targets(&key, path.clone(), Some(agent.clone()));
        spawn_detached(async move {
            // Agent access and the desktop's own ability to read a preview are
            // distinct. Never focus an error page on behalf of a saved layout.
            let current = || {
                store.instances.with_untracked(|list| {
                    list.iter().any(|i| {
                        i.key() == key
                            && i.link == Link::Live
                            && file_grant(i, &path) == Some(grant.as_str())
                    })
                }) && store.live_agent(&key, &agent).is_some()
                    && !store.quitting.get_untracked()
                    && !d.pages.with_untracked(|pages| pages.contains_key(&key))
            };
            if !allowed.await.is_ok_and(|paths| paths.contains(&agent)) || !current() {
                return;
            }
            let Ok(content @ PageContent::File(_)) =
                store.fetch_page(key.clone(), path.clone()).await
            else {
                return;
            };
            let source = Target::Agent(key.clone(), agent.clone());
            if !current()
                || !matches!(d.scope.get_untracked(), super::scope::NamespaceScope::All)
                || !d
                    .board
                    .with_untracked(|b| b.tile(id).is_some_and(|t| !t.hidden && t.target == source))
            {
                return;
            }
            let mut open = false;
            let mut reveal = None;
            d.board.update(|b| {
                if let Some(file) = b.insert_saved(Some(id), Target::Namespace(key.clone()), width)
                {
                    open = true;
                    if let Some(Neighbor::File(x)) = focused
                        && b.active == Some(id)
                        && !store.composer_typing_guarded()
                        && !store.desktop_shortcuts_blocked()
                        && d.scroll_x.get_untracked() == original_x
                        && d.monitor_return.with_untracked(Option::is_none)
                    {
                        b.select(file);
                        reveal = Some(x);
                    }
                }
            });
            if let Some(x) = reveal {
                d.scroll_to(x as f32);
            }
            if open {
                d.pages.update(|pages| {
                    pages.insert(
                        key,
                        super::namespace::Page {
                            path,
                            content,
                            source: Some((id, source)),
                            ..Default::default()
                        },
                    );
                });
            }
        });
    }
}
