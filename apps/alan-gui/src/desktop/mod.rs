//! A single scrollable surface. Only the selected tile owns the SDK composer
//! and keyboard controls. Other tiles are read-only projections of owner files.
pub(crate) mod agents_monitor;
mod blank;
pub(crate) use blank::empty_conversation;
pub(crate) mod delegation;
pub(crate) mod island;
mod launch;
mod layout;
mod look;
mod menu;
mod mini;
mod namespace;
pub(crate) mod scope;
mod surface;
mod update_popover;
mod welcome;
use crate::model::MountChip;
use crate::state::{Instance, StageTab, Store};
pub(crate) use layout::Target;
use layout::{Board, Id};
pub(crate) use menu::{bar, menu, monitor_left};
use nsh_core::prelude::*;
use nsh_ui_sdk::AgentChoice;
use std::collections::{HashMap, VecDeque};
pub(crate) use surface::render;
pub(crate) use welcome::fetch as fetch_catalog;

#[derive(Default, Clone, PartialEq)]
struct Draft {
    text: String,
    mounts: Vec<MountChip>,
    stage: StageTab,
    missed_steer: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Desktop {
    board: Signal<Board>,
    pub menu: Signal<Option<&'static str>>,
    blank_text: Signal<HashMap<Id, String>>,
    drafts: Signal<HashMap<Target, Draft>>,
    parked: Signal<HashMap<Target, VecDeque<Draft>>>,
    owner: Signal<Target>,
    scroll_x: Signal<f32>,
    reveal: Signal<u64>,
    pub delegation: Signal<bool>,
    pub agents_monitor: Signal<bool>,
    pub monitor_filter: Signal<agents_monitor::MonitorFilter>,
    pub scope: Signal<scope::NamespaceScope>,
    pub scope_open: Signal<bool>,
    pub resuming: Signal<Option<crate::work::Choice>>,
    pub failed_creations: Signal<Vec<alan_agent_protocol::NewAgentRequest>>,
    pages: Signal<HashMap<String, namespace::Page>>,
    settings_deactivating_for_focus: Stored<bool>,
}

impl Desktop {
    pub(crate) fn uses_pool(&self, target: &str) -> bool {
        self.board.with(|b| {
            b.tiles
                .iter()
                .any(|t| t.model.as_ref().is_some_and(|m| m.target == target))
        })
    }
    pub(crate) fn settings_width(&self) -> f32 {
        self.board.with(|b| {
            b.tiles
                .iter()
                .find(|t| t.target == Target::Settings)
                .map_or(b.viewport, |t| b.width(t))
        })
    }

    pub(crate) fn chat_model(
        &self,
        key: &str,
        agent: &str,
    ) -> Option<crate::submissions::Selection> {
        self.board.with_untracked(|b| {
            b.tiles
                .iter()
                .find(|t| matches!(&t.target,Target::Agent(k,a) if k==key && a==agent))
                .and_then(|t| t.model.clone())
        })
    }
    pub(crate) fn tile_model(&self, id: Option<Id>) -> Option<crate::submissions::Selection> {
        self.board
            .with(|b| b.tile(id.or(b.active)?).and_then(|t| t.model.clone()))
    }
    pub(crate) fn set_tile_model(&self, id: Id, model: Option<crate::submissions::Selection>) {
        self.board.update(|b| {
            let Some(target) = b.tile(id).map(|t| t.target.clone()) else {
                return;
            };
            for t in &mut b.tiles {
                if t.id == id || (matches!(target, Target::Agent(..)) && t.target == target) {
                    t.model = model.clone();
                }
            }
        })
    }
    pub(crate) fn active_id(&self) -> Option<Id> {
        self.board.with(|b| b.active)
    }

    fn measure_tag(self, id: Id, side: usize, width: f32) {
        let width = width.ceil();
        if width > 0.
            && self
                .board
                .with_untracked(|b| b.tile(id).is_some_and(|t| t.tag_widths[side] != width))
        {
            self.board.update(|b| {
                if let Some(p) = b.tiles.iter().position(|t| t.id == id) {
                    let before = b.width(&b.tiles[p]);
                    b.tiles[p].tag_widths[side] = width;
                    if b.active == Some(id) && b.width(&b.tiles[p]) > before {
                        self.reveal.update(|n| *n += 1);
                    }
                }
            });
        }
    }

    pub fn new() -> Self {
        Self {
            board: signal(Board::default()),
            menu: signal(None),
            blank_text: signal(HashMap::new()),
            drafts: signal(HashMap::new()),
            parked: signal(HashMap::new()),
            owner: signal(Target::Home),
            scroll_x: signal(0.),
            reveal: signal(0),
            delegation: signal(false),
            agents_monitor: signal(false),
            monitor_filter: signal(agents_monitor::MonitorFilter::All),
            scope: signal(scope::NamespaceScope::All),
            scope_open: signal(false),
            resuming: signal(None),
            failed_creations: signal(vec![]),
            pages: signal(HashMap::new()),
            settings_deactivating_for_focus: stored(false),
        }
    }
}

fn current(store: Store) -> Target {
    if let Some(i) = store.focused() {
        // While reconnecting, keep the last known Root identity for this boot.
        // Never substitute the last selected child for Root.
        let path = if i.agent.is_none() && !i.snap.root_agent.is_empty() {
            i.snap.root_agent.clone()
        } else {
            i.agent_path()
        };
        Target::Agent(i.key().into(), path)
    } else if let Some(p) = store.selected_project.get() {
        Target::Project(p)
    } else {
        Target::Home
    }
}

impl Desktop {
    // Keep terminal evidence available for a one-off child whose Tape is gone.
    fn results_for(&self, store: Store, id: Id) -> Vec<String> {
        match self.board.with(|b| b.tile(id).map(|t| t.target.clone())) {
            Some(Target::Agent(boot, agent)) => store.child_results(&boot, &agent),
            _ => Vec::new(),
        }
    }

    pub(crate) fn contains(&self, target: &Target) -> bool {
        self.board
            .with(|b| b.tiles.iter().any(|t| &t.target == target))
    }

    pub(crate) fn has_unsent_drafts(&self) -> bool {
        let saved = self.drafts.with(|m| {
            m.values()
                .any(|d| !d.text.trim().is_empty() || !d.mounts.is_empty())
        });
        let parked = self.parked.with(|m| m.values().any(|q| !q.is_empty()));
        let blank = self
            .blank_text
            .with(|m| m.values().any(|s| !s.trim().is_empty()));
        saved || parked || blank
    }

    fn park(&self, target: Target, draft: Draft) {
        if !draft.text.is_empty() || !draft.mounts.is_empty() {
            self.parked
                .update(|m| m.entry(target).or_default().push_back(draft));
        }
    }

    // Migrate the identity of an existing view, including drafts parked while
    // the host was starting in the background. Only aliases are rewritten.
    pub(crate) fn rebind(&self, alias: Target, target: &Target) {
        if &alias == target {
            return;
        }
        if self.owner.get_untracked() == alias {
            self.owner.set(target.clone());
        }
        self.parked.update(|m| {
            if let Some(drafts) = m.remove(&alias) {
                m.entry(target.clone()).or_default().extend(drafts);
            }
        });
        // When the active alias acquires a concrete PID the composer stays
        // live. A previously saved draft for that PID must leave the map
        // before the next focus change can overwrite it.
        let active = self.owner.get_untracked() == *target;
        self.drafts.update(|m| {
            if active && let Some(saved) = m.remove(target) {
                self.park(target.clone(), saved);
            }
            if let Some(draft) = m.remove(&alias) {
                if active || m.contains_key(target) {
                    self.park(target.clone(), draft);
                } else {
                    m.insert(target.clone(), draft);
                }
            }
        });
        if untracked(|| self.contains(&alias)) {
            self.board.update(|b| {
                for tile in &mut b.tiles {
                    if tile.target == alias {
                        tile.target = target.clone();
                    }
                }
            });
        }
    }
}

pub(crate) fn install(store: Store) {
    on_key("alt+[", move |_| store.step(-1));
    on_key("alt+]", move |_| store.step(1));
    on_key("mod+n", move |_| store.new_view());
    on_key("mod+shift+n", move |_| store.new_unbound_view());

    on_key("mod+shift+b", move |_| {
        if !store.desktop_shortcuts_blocked() {
            store.browse_active("/")
        }
    });
    for (binding, action) in [
        ("mod+shift+f", Store::toggle_width as fn(&Store, Id)),
        ("mod+shift+w", Store::close_view),
    ] {
        on_key(binding, move |_| {
            if !store.desktop_shortcuts_blocked() {
                let matcher = scope::ScopeMatcher::for_store_untracked(store);
                if let Some(id) = store.desktop.board.with_untracked(|b| {
                    b.active.filter(|_| !b.overview).filter(|id| {
                        b.tile(*id)
                            .is_some_and(|t| !t.hidden && matcher.matches(&t.target))
                    })
                }) {
                    action(&store, id);
                }
            }
        });
    }
    let d = store.desktop;
    effect(move || {
        let next = current(store);
        if d.owner.get_untracked() == next {
            return;
        }
        untracked(|| {
            if let Target::Agent(boot, path) = &next
                && let Some(i) = store.focused()
                && (i.agent.is_none() || i.snap.root_agent == *path)
            {
                if i.managed
                    && let Some(project) = store.matched_project_for_instance(boot)
                {
                    d.rebind(Target::Project(project.project_key), &next);
                }
                d.rebind(Target::Agent(boot.clone(), "/agent/root".into()), &next);
            }
            let prev = d.owner.get_untracked();
            if prev != next {
                let draft = Draft {
                    text: store.draft.get_untracked(),
                    mounts: store.mount_chips.get_untracked(),
                    stage: store.stage_tab.get_untracked(),
                    ..Default::default()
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
                store.viewport_tape_frame.set(None);
            }
            d.owner.set(next.clone());
            d.board.update(|b| {
                if let Some(tile) = b.active.and_then(|id| b.tile(id))
                    && (tile.target == next
                        || (next == Target::Home
                            && matches!(tile.target, Target::Blank(_) | Target::Welcome))
                        || matches!(&tile.target, Target::Namespace(k) | Target::Diff(k) if Some(k.as_str()) == next.boot()))
                {
                    return;
                }
                if next == Target::Home {
                    b.active = None;
                    b.overview = false;
                } else {
                    b.open(next, false);
                    d.reveal.update(|n| *n += 1);
                }
            });
        });
    });
    effect(move || {
        if store.settings_open.get() {
            d.settings_deactivating_for_focus.replace(false);
        } else if !d.settings_deactivating_for_focus.replace(false)
            && d.board.with_untracked(|b| {
                b.tiles
                    .iter()
                    .any(|t| t.target == Target::Settings && !t.hidden)
            })
        {
            crate::state::spawn_detached(async move {
                if !store.settings_open.try_get().unwrap_or(true) {
                    store.close_settings();
                }
            });
        }
    });
}

impl Store {
    /// Presentation identity is separate from the Process selected for attachment.
    /// A Namespace page can be active while that Process remains selected.
    pub(crate) fn focus_view(&self) -> serde_json::Value {
        use nsh_ui_sdk::AgentChoice;
        use serde_json::json;
        self.desktop.board.with(|board| {
            if board.overview {
                return json!({"kind":"overview","tile_id":null});
            }
            let Some(tile) = board
                .active
                .and_then(|id| board.tile(id))
                .filter(|tile| !tile.hidden)
            else {
                return json!({"kind":"home","tile_id":null});
            };
            let id = tile.id;
            match &tile.target {
                Target::Blank(env) => blank::identity(id, env),
                Target::RestoringSlot(slot) => {
                    json!({"kind":"restoring","tile_id":id,"slot_id":slot})
                }
                Target::Home => json!({"kind":"home","tile_id":id}),
                Target::Project(project) => {
                    json!({"kind":"project","tile_id":id,"project_key":project})
                }
                Target::Welcome => json!({"kind":"welcome","tile_id":id}),
                Target::Settings => json!({"kind":"settings","tile_id":id}),
                Target::Quartermaster => {
                    json!({"kind":"quartermaster","tile_id":id,"path":"/mnt/package"})
                }
                Target::Memory => json!({"kind":"memory","tile_id":id,"path":"/mnt/mem"}),
                Target::Diff(boot) => json!({"kind":"diff","tile_id":id,"boot_id":boot,
                    "path":"/mnt/branch","file":tile.diff_file}),
                Target::Namespace(boot) => self.desktop.pages.with(|pages| {
                    json!({"kind":"namespace","tile_id":id,"boot_id":boot,
                    "path":pages.get(boot).map(|p|p.path.as_str())})
                }),
                Target::Agent(boot, path) => {
                    let stage = self.stage_tab.get();
                    json!({"kind":"agent","tile_id":id,"boot_id":boot,"path":path,
                        "stage":stage.to_wire()})
                }
            }
        })
    }

    pub(crate) fn desktop_boot_order(&self) -> (Vec<String>, Option<String>) {
        self.desktop.board.with_untracked(|b| {
            let mut order = Vec::new();
            for tile in &b.tiles {
                if let Some(boot) = tile.target.boot()
                    && !order.iter().any(|k: &String| k == boot)
                {
                    order.push(boot.to_string());
                }
            }
            let focused = b
                .active
                .and_then(|id| b.tile(id))
                .and_then(|t| t.target.boot())
                .map(str::to_string);
            (order, focused)
        })
    }

    pub(crate) fn draft_and_stage_for_root(
        &self,
        boot: &str,
        root_agent: &str,
        active_stage: &str,
    ) -> (String, String) {
        let is_root =
            |path: &str| path == "/agent/root" || (!root_agent.is_empty() && path == root_agent);
        if let Target::Agent(owner_boot, owner_path) = self.desktop.owner.get_untracked()
            && owner_boot == boot
            && is_root(&owner_path)
        {
            return (self.draft.get_untracked(), active_stage.to_string());
        }
        if self.focus.get_untracked().as_deref() == Some(boot)
            && self.instances.with_untracked(|list| {
                list.iter()
                    .find(|i| i.key() == boot)
                    .is_some_and(|i| is_root(&i.agent_path()))
            })
        {
            return (self.draft.get_untracked(), active_stage.to_string());
        }
        self.desktop.drafts.with_untracked(|map| {
            for (target, draft) in map {
                if let Target::Agent(t_boot, t_path) = target
                    && t_boot == boot
                    && is_root(t_path)
                {
                    return (draft.text.clone(), draft.stage.to_wire().to_string());
                }
            }
            (String::new(), "conversation".to_string())
        })
    }

    pub(crate) fn set_target_stage(&self, target: Target, stage: StageTab) {
        if current(*self) == target {
            self.stage_tab.set(stage);
        } else {
            self.desktop.drafts.update(|m| {
                m.entry(target).or_default().stage = stage;
            });
        }
    }

    pub(crate) fn dismiss_target(&self, target: &Target) {
        let ids: Vec<Id> = self.desktop.board.with_untracked(|b| {
            b.tiles
                .iter()
                .filter(|t| &t.target == target)
                .map(|t| t.id)
                .collect()
        });
        for id in ids {
            self.desktop.board.update(|b| b.dismiss(id, true));
        }
    }

    pub(crate) fn visible_agent(&self) -> Option<Instance> {
        let i = self.focused()?;
        if i.link != crate::state::Link::Live || !i.snap_current() || i.snap.child_issue.is_some() {
            return None;
        }
        let matcher = scope::ScopeMatcher::for_store_untracked(*self);
        self.desktop.board.with_untracked(|b| {
            let t = b.tile(b.active?)?;
            if b.overview
                || t.hidden
                || !matcher.matches(&t.target)
                || !matches!(&t.target, Target::Agent(k, p) if k == i.key() && p == &i.snap.agent)
            {
                return None;
            }
            Some(i)
        })
    }

    pub(crate) fn stage_obscured(&self) -> bool {
        let matcher = scope::ScopeMatcher::for_store(*self);
        self.desktop.board.with(|b| {
            if b.overview {
                return true;
            }
            match b.active.and_then(|id| b.tile(id)) {
                Some(t) if t.hidden || !matcher.matches(&t.target) => true,
                Some(t) => matches!(
                    t.target,
                    Target::Namespace(_)
                        | Target::Diff(_)
                        | Target::Blank(_)
                        | Target::Settings
                        | Target::Quartermaster
                        | Target::Memory
                        | Target::Welcome
                ),
                None => false,
            }
        })
    }
    // A Namespace uses an instance for reads without owning its Agent stage.
    // Re-selecting that same instance does not trigger the owner-change effect.
    pub(crate) fn reveal_bound_agent(&self) {
        if self.stage_obscured()
            && let target @ Target::Agent(..) = current(*self)
        {
            self.ensure_target_in_scope(&target);
            self.desktop.board.update(|b| {
                b.open(target, false);
            });
            self.desktop.reveal.update(|n| *n += 1);
        }
    }
    pub(crate) fn recover_prompt(
        &self,
        key: String,
        agent: String,
        body: String,
        mounts: Vec<MountChip>,
    ) {
        self.restore_draft(Target::Agent(key, agent), body, mounts);
    }

    // Never append text to a command or combine mounts from independent submissions.
    pub(crate) fn restore_draft(&self, target: Target, body: String, mounts: Vec<MountChip>) {
        let draft = Draft {
            text: body,
            mounts,
            ..Default::default()
        };
        if current(*self) == target {
            if self.draft.with_untracked(String::is_empty)
                && self.mount_chips.with_untracked(Vec::is_empty)
            {
                self.draft.set(draft.text);
                self.mount_chips.set(draft.mounts);
            } else {
                self.desktop.park(target, draft);
            }
        } else {
            self.desktop.drafts.update(|m| {
                let saved = m.entry(target.clone()).or_default();
                if saved.text.is_empty() && saved.mounts.is_empty() {
                    saved.text = draft.text;
                    saved.mounts = draft.mounts;
                } else {
                    self.desktop.park(target, draft);
                }
            });
        }
    }

    pub(crate) fn park_missed_steer(&self, key: String, agent: String, text: String) {
        // Only restore editable text. A later submission chooses its own mounts.
        self.desktop.parked.update(|all| {
            all.entry(Target::Agent(key, agent))
                .or_default()
                .push_front(Draft {
                    text,
                    missed_steer: true,
                    ..Default::default()
                });
        });
    }

    pub(crate) fn missed_steer_preview(&self) -> Option<String> {
        let target = self.desktop.owner.get();
        self.desktop.parked.with(|all| {
            let draft = all.get(&target)?.front()?;
            draft
                .missed_steer
                .then(|| crate::state::preview(&draft.text, 60))
        })
    }

    pub(crate) fn parked_count(&self) -> usize {
        let target = self.desktop.owner.get();
        self.desktop
            .parked
            .with(|m| m.get(&target).map_or(0, VecDeque::len))
    }

    pub(crate) fn next_draft(&self) {
        let target = self.desktop.owner.get_untracked();
        if current(*self) != target {
            return;
        }
        let mut next = None;
        self.desktop.parked.update(|m| {
            if let Some(q) = m.get_mut(&target) {
                next = q.pop_front();
                if q.is_empty() {
                    m.remove(&target);
                }
            }
        });
        if let Some(draft) = next {
            self.desktop.park(
                target,
                Draft {
                    text: self.draft.get_untracked(),
                    mounts: self.mount_chips.get_untracked(),
                    ..Default::default()
                },
            );
            self.draft.set(draft.text);
            self.mount_chips.set(draft.mounts);
        }
    }

    pub(crate) fn remove_boot(&self, key: &str) {
        self.desktop
            .parked
            .update(|m| m.retain(|t, _| t.boot() != Some(key)));
        self.desktop.pages.update(|m| {
            m.remove(key);
        });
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
    pub(crate) fn show_diff(&self) {
        if let Some(boot) = self.focus.get_untracked() {
            self.open_tile(Target::Diff(boot), false);
        }
    }
    pub(crate) fn active_diff(&self) -> Option<Id> {
        self.desktop.board.with(|b| {
            let tile = b.tile(b.active?)?;
            (!b.overview
                && !tile.hidden
                && matches!(&tile.target, Target::Diff(k) if self.focus.get().as_ref() == Some(k)))
            .then_some(tile.id)
        })
    }
    pub(crate) fn diff_file(&self, id: Id) -> Option<String> {
        self.desktop.board.with(|b| b.tile(id)?.diff_file.clone())
    }
    pub(crate) fn select_diff_file(&self, id: Id, file: Option<String>) {
        self.desktop.board.update(|b| {
            if let Some(t) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id && matches!(t.target, Target::Diff(_)))
            {
                t.diff_file = file;
            }
        });
    }
    pub(crate) fn ensure_target_in_scope(&self, target: &Target) {
        let current_scope = self.desktop.scope.get_untracked();
        if matches!(current_scope, scope::NamespaceScope::All) {
            return;
        }
        if !untracked(|| scope::tile_matches_scope(*self, target, &current_scope)) {
            self.desktop.scope.set(scope::NamespaceScope::All);
        }
    }
    pub(super) fn scoped_width(&self, id: Id) -> f32 {
        self.desktop
            .board
            .with(|b| b.tile(id).map_or(0., |t| b.width(t)))
    }
    pub(super) fn scoped_extent(&self, tracked: bool) -> f32 {
        if tracked {
            let m = scope::ScopeMatcher::for_store(*self);
            self.desktop
                .board
                .with(|b| b.extent_where(|t| m.matches(&t.target)))
        } else {
            let m = scope::ScopeMatcher::for_store_untracked(*self);
            self.desktop
                .board
                .with_untracked(|b| b.extent_where(|t| m.matches(&t.target)))
        }
    }
    pub(super) fn scoped_has_multiple(&self) -> bool {
        let m = scope::ScopeMatcher::for_store(*self);
        self.desktop
            .board
            .with(|b| b.visible_where(|t| m.matches(&t.target)).nth(1).is_some())
    }
    pub(super) fn scoped_dock_rect(&self, id: Id, track: f32) -> (f32, f32) {
        let m = scope::ScopeMatcher::for_store(*self);
        self.desktop.board.with(|b| {
            let ext = b.extent_where(|t| m.matches(&t.target));
            let left = track * b.start_where(id, |t| m.matches(&t.target)) / ext;
            let width = b.tile(id).map_or(0., |t| track * b.width(t) / ext);
            (left, width)
        })
    }
    pub(crate) fn open_tile(&self, target: Target, another: bool) {
        let source = self.desktop.board.with_untracked(|b| b.active);
        self.open_tile_from(source, target, another);
    }
    fn open_tile_from(&self, source: Option<Id>, target: Target, another: bool) {
        self.ensure_target_in_scope(&target);
        let m = scope::ScopeMatcher::for_store_untracked(*self);
        self.desktop.board.update(|b| {
            let source = source.filter(|id| b.tile(*id).is_some_and(|t| m.matches(&t.target)));
            b.open_from(source, target, another);
        });
        self.activate_selected(true);
    }
    fn activate_selected(&self, reveal: bool) {
        let d = self.desktop;
        d.menu.set(None);
        d.scope_open.set(false);
        d.agents_monitor.set(false);
        let target = d
            .board
            .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()));
        let is_settings = target == Some(Target::Settings);
        if self.settings_open.get_untracked() != is_settings {
            if !is_settings {
                d.settings_deactivating_for_focus.replace(true);
            }
            self.settings_open.set(is_settings);
        }
        let is_quartermaster = target == Some(Target::Quartermaster);
        if self.quartermaster_open.get_untracked() != is_quartermaster {
            self.quartermaster_open.set(is_quartermaster);
        }
        let is_memory = target == Some(Target::Memory);
        if self.memory_open.get_untracked() != is_memory {
            self.memory_open.set(is_memory);
        }
        match target {
            Some(Target::Settings | Target::Quartermaster | Target::Memory | Target::Welcome) => {}
            Some(Target::Agent(key, path)) => {
                if path == "/agent/root" {
                    self.select_instance(&key);
                } else {
                    self.focus_agent(&key, path);
                }
            }
            Some(Target::Namespace(key) | Target::Diff(key)) => {
                if self.focus.get_untracked().as_deref() != Some(&key) {
                    self.bind_instance(&key);
                }
            }
            Some(Target::Project(key)) => self.select_project(&key),
            Some(Target::Blank(_)) => {
                // Clear the fallback project first. A synchronous observer must
                // never select a project tile between the old Agent and New.
                self.selected_project.set(None);
                self.focus.set(None);
                self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
            }
            _ => self.clear_focus(),
        }
        if reveal {
            d.reveal.update(|n| *n += 1);
        }
    }
    pub(crate) fn desktop_shortcuts_blocked(&self) -> bool {
        self.confirm_quit.get_untracked()
            || self.confirm_action.with_untracked(Option::is_some)
            || self.open_prompt.with_untracked(Option::is_some)
            || self.desktop.delegation.get_untracked()
            || self.desktop.scope_open.get_untracked()
            || self.desktop.agents_monitor.get_untracked()
            || self.workstream_form_open.get_untracked()
            || self.mount_picker_open.get_untracked()
            || self.palette_open.get_untracked()
            || self.yield_inspect_open.get_untracked()
    }
    fn active_target(&self) -> Option<Target> {
        let m = scope::ScopeMatcher::for_store(*self);
        self.desktop.board.with(|b| {
            b.active
                .and_then(|id| b.tile(id))
                .filter(|t| !b.overview && !t.hidden && m.matches(&t.target))
                .map(|t| t.target.clone())
        })
    }
    fn toggle_width(&self, id: Id) {
        let d = self.desktop;
        let m = scope::ScopeMatcher::for_store_untracked(*self);
        d.board.update(|b| {
            d.scroll_x
                .set(b.toggle_fill(id, d.scroll_x.get_untracked(), |t| m.matches(&t.target)));
        });
        self.activate(id);
    }
    fn close_view(&self, id: Id) {
        if self
            .desktop
            .board
            .with_untracked(|b| b.tile(id).is_some_and(|t| t.target == Target::Welcome))
        {
            self.finish_welcome();
            return;
        }
        let has_blank_text = self
            .desktop
            .blank_text
            .with_untracked(|m| m.get(&id).is_some_and(|s| !s.trim().is_empty()));
        let draft_scope = crate::canvas::draft_scope_key(id);
        let has_draft_chips = self
            .composer_chips
            .with_untracked(|c| c.has_any(&draft_scope));
        if has_blank_text || has_draft_chips {
            let store = *self;
            self.request_confirm(
                "Discard unsent draft?",
                "This view has an unsent draft that has not been submitted to any Alan host.",
                "Discard & Close",
                move || store.dismiss(id, true),
            );
        } else {
            self.dismiss(id, true)
        }
    }
    pub(crate) fn activate(&self, id: Id) {
        if let Some(target) = self
            .desktop
            .board
            .with_untracked(|b| b.tile(id).map(|t| t.target.clone()))
        {
            self.ensure_target_in_scope(&target);
        }
        self.desktop.board.update(|b| b.select(id));
        self.activate_selected(true);
    }
    fn activate_tab(&self, id: Id, tab: StageTab) {
        if let Some((k, p)) = destination(*self, id) {
            let target = Target::Agent(k, p);
            if self.desktop.owner.get_untracked() != target {
                self.desktop
                    .drafts
                    .update(|m| m.entry(target).or_default().stage = tab);
            }
        }
        self.activate(id);
        if self.desktop.owner.get_untracked() == current(*self) {
            self.stage_tab.set(tab);
        }
    }
    fn dismiss(&self, id: Id, close: bool) {
        let active = self.desktop.board.with_untracked(|b| b.active == Some(id));
        if close {
            self.desktop.blank_text.update(|m| {
                m.remove(&id);
            });
            let draft_scope = crate::canvas::draft_scope_key(id);
            if self
                .composer_chips
                .with_untracked(|c| c.has_scope(&draft_scope))
            {
                self.composer_chips.update(|c| c.remove_scope(&draft_scope));
            }
            self.prompt_history.with(|h| h.remove_scope(&draft_scope));
        }
        let m = scope::ScopeMatcher::for_store_untracked(*self);
        self.desktop
            .board
            .update(|b| b.dismiss_where(id, close, |t| m.matches(&t.target)));
        if active {
            self.activate_selected(true);
        }
    }
    pub(crate) fn step(&self, dir: isize) {
        let m = scope::ScopeMatcher::for_store_untracked(*self);
        let next = self.desktop.board.with_untracked(|b| {
            let ids = b
                .visible_where(|t| m.matches(&t.target))
                .map(|t| t.id)
                .collect::<Vec<_>>();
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
    // Receipts, Quick Open and Namespace pages can outlive the observed Process.
    pub(super) fn live_agent(&self, key: &str, path: &str) -> Option<String> {
        self.instances.with(|list| {
            let i = list
                .iter()
                .find(|i| i.key() == key && i.link == crate::state::Link::Live)?;
            let path = if path == "/agent/root" {
                &i.snap.root_agent
            } else {
                path
            };
            i.snap
                .processes
                .iter()
                .find(|p| p.agent_path == path && p.status != "exited")
                .map(|p| p.agent_path.clone())
        })
    }
    pub(crate) fn reveal_process(&self, key: &str, path: &str) {
        if let Some(path) = self.live_agent(key, path) {
            self.open_agent(key.to_owned(), path, false);
        } else {
            self.toast
                .set(Some(("Agent no longer available".into(), false)));
        }
    }

    pub(crate) fn open_agent(&self, key: String, path: String, another: bool) {
        self.open_tile(Target::Agent(key, path), another);
    }
    pub(crate) fn close_settings(&self) {
        self.settings_open.set(false);
        let ids: Vec<Id> = self.desktop.board.with_untracked(|b| {
            b.tiles
                .iter()
                .filter(|t| t.target == Target::Settings && !t.hidden)
                .map(|t| t.id)
                .collect()
        });
        for id in ids {
            self.dismiss(id, true);
        }
    }
    pub(crate) fn toggle_desktop(&self) {
        self.desktop.board.update(|b| b.overview = !b.overview);
        self.desktop.reveal.update(|n| *n += 1);
    }
}

fn instance(store: Store, key: &str) -> Option<Instance> {
    store
        .instances
        .with(|list| list.iter().find(|i| i.key() == key).cloned())
}

pub(crate) fn window_commands(store: Store) -> Vec<(Id, String, bool, bool)> {
    store.desktop.board.with(|b| {
        b.tiles
            .iter()
            .map(|tile| {
                (
                    tile.id,
                    surface::description(store, &tile.target),
                    tile.hidden,
                    b.active == Some(tile.id) && !b.overview,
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
pub use namespace::PageContent;
pub(crate) use namespace::{HISTORY, read_page};
pub(crate) use surface::hint;

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod desktop_tests;
#[cfg(test)]
mod product_gate;
#[cfg(test)]
mod tests;
