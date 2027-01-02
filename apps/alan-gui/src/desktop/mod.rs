//! A single scrollable surface. Only the selected tile owns the SDK composer
//! and keyboard controls. Other tiles are read-only projections of owner files.
pub(crate) mod agents_monitor;
mod blank;
pub(crate) use blank::empty_conversation;
pub(crate) mod delegation;
mod drafts;
pub(crate) use drafts::DraftField;
pub(crate) mod external_window;
#[cfg(target_os = "linux")]
mod external_window_linux;
#[cfg(all(test, unix))]
mod external_window_tests;
mod feeds;
pub(crate) mod island;
mod launch;
mod layout;
mod look;
mod menu;
mod mini;
mod monitor;
mod namespace;
pub(crate) mod point;
mod presentation;
pub(crate) mod records;
mod recovery_layout;
#[cfg(test)]
mod restore_tests;
pub(crate) mod scope;
mod surface;
mod update_popover;
mod welcome;
use crate::model::MountChip;
use crate::state::{Instance, StageTab, Store};
#[cfg(target_os = "linux")]
pub(crate) use external_window_linux::register_components as register_linux_native_components;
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
    tape: crate::tape_view::Reading,
    missed_steer: bool,
    parked_chips: Option<crate::canvas::ScopeChips>,
}

#[derive(Clone, Copy)]
pub(crate) struct Desktop {
    board: Signal<Board>,
    /// Display-only canvas. It owns no bridge, keyboard shortcuts or Agent controls.
    pub(crate) reading_tile: Option<u64>,
    frames: Signal<HashMap<Target, feeds::Frame>>,
    pub menu: Signal<Option<&'static str>>,
    blank_text: Signal<HashMap<Id, String>>,
    blank_mounts: Signal<HashMap<Id, Vec<MountChip>>>,
    drafts: Signal<HashMap<Target, Draft>>,
    parked: Signal<HashMap<Target, VecDeque<Draft>>>,
    owner: Signal<Target>,
    scroll_x: Signal<f32>,
    reveal: Signal<u64>,
    pub delegation: Signal<bool>,
    pub route: Signal<Option<delegation::route::Review>>,
    pub(crate) shadow_plans: Stored<VecDeque<delegation::plan::ShadowComparison>>,
    pub(crate) project_paths_exist: Stored<HashMap<String, bool>>,
    pub dispatch: Signal<Option<crate::client::ProjectStart>>,
    pub(crate) method_from: Signal<Option<island::order::personal::Origin>>,
    method_request: Signal<Option<island::order::personal::Request>>,
    pub(crate) method_trial: Signal<Option<island::order::personal::Request>>,
    pub(crate) editing_method: Signal<bool>,
    monitor_rules: Signal<island::order::Book>,
    caret: Stored<Option<point::inline::Caret>>,
    pub(crate) point: Signal<Option<point::Picker>>,
    monitor_order: Signal<Option<island::OrderPanel>>,
    pub monitor_detail: Signal<Option<(String, String)>>,
    pub(crate) root_review: Signal<Option<(crate::state::Attention, std::time::Instant)>>,
    monitor_return: Signal<Option<monitor::ReturnTo>>,
    scroll_request: Stored<Option<f32>>,
    pub monitor_filter: Signal<agents_monitor::MonitorFilter>,
    pub scope: Signal<scope::MachineScope>,
    pub scope_open: Signal<bool>,
    pub resuming: Signal<Option<crate::work::Choice>>,
    pub failed_creations: Signal<Vec<alan_agent_protocol::NewAgentRequest>>,
    pages: Signal<HashMap<String, namespace::Page>>,
    pub(super) external_rev: Signal<u64>,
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
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                t.model = model;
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
            reading_tile: None,
            frames: signal(HashMap::new()),
            menu: signal(None),
            blank_text: signal(HashMap::new()),
            blank_mounts: signal(HashMap::new()),
            drafts: signal(HashMap::new()),
            parked: signal(HashMap::new()),
            owner: signal(Target::Home),
            scroll_x: signal(0.),
            reveal: signal(0),
            delegation: signal(false),
            route: signal(None),
            shadow_plans: stored(VecDeque::new()),
            project_paths_exist: stored(HashMap::new()),
            dispatch: signal(None),
            caret: stored(None),
            point: signal(None),
            monitor_order: signal(None),
            method_from: signal(None),
            method_request: signal(None),
            method_trial: signal(None),
            editing_method: signal(false),
            monitor_rules: signal(island::order::Book::load()),
            monitor_detail: signal(None),
            root_review: signal(None),
            monitor_return: signal(None),
            scroll_request: stored(None),
            monitor_filter: signal(agents_monitor::MonitorFilter::All),
            scope: signal(scope::MachineScope::All),
            scope_open: signal(false),
            resuming: signal(None),
            failed_creations: signal(vec![]),
            pages: signal(HashMap::new()),
            external_rev: signal(0),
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
        saved
            || parked
            || blank
            || self
                .blank_mounts
                .with(|m| m.values().any(|v| !v.is_empty()))
    }

    fn park(&self, target: Target, draft: Draft) {
        if !draft.text.is_empty() || !draft.mounts.is_empty() || draft.parked_chips.is_some() {
            self.parked
                .update(|m| m.entry(target).or_default().push_back(draft));
        }
    }
}

pub(crate) fn install(store: Store) {
    feeds::install(store);
    external_window::install(store);
    store.workbench_key("alt+[", move || store.step(-1));
    store.workbench_key("alt+]", move || store.step(1));
    store.workbench_key("mod+n", move || store.new_view());
    store.workbench_key("mod+shift+n", move || store.new_unbound_view());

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
    monitor::install(store);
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
                    store.rebind(Target::Project(project.project_key), &next);
                }
                store.rebind(Target::Agent(boot.clone(), "/agent/root".into()), &next);
            }
            drafts::switch(store, &next);
            d.owner.set(next.clone());
            d.board.update(|b| {
                if let Some(tile) = b.active.and_then(|id| b.tile(id))
                    && (tile.target == next
                        || (next == Target::Home
                            && matches!(tile.target, Target::Blank(_) | Target::RestoringSlot(_) | Target::Monitor | Target::Welcome | Target::Quartermaster | Target::Memory | Target::ExternalWindow(_) | Target::Settings | Target::Record(..)))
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
        let visible = scope::ScopeMatcher::for_store(*self);
        self.desktop.board.with(|board| {
            if board.overview {
                return json!({"kind":"overview","tile_id":null});
            }
            let Some(tile) = board
                .active
                .and_then(|id| board.tile(id))
                .filter(|tile| !tile.hidden && visible.matches(&tile.target))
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
                Target::Monitor => json!({"kind":"monitor","tile_id":id}),
                Target::Welcome => json!({"kind":"welcome","tile_id":id}),
                Target::Settings => json!({"kind":"settings","tile_id":id}),
                Target::Quartermaster => {
                    json!({"kind":"quartermaster","tile_id":id,"path":"/mnt/package"})
                }
                Target::Memory => json!({"kind":"memory","tile_id":id,"path":"/mnt/mem"}),
                Target::ExternalWindow(wid) => {
                    json!({"kind":"external_window","tile_id":id,"window_id":wid})
                }
                Target::Record(boot, path) => {
                    json!({"kind":"record","tile_id":id,"boot_id":boot,"path":path})
                }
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

    pub(crate) fn draft_and_stage_for_agent(
        &self,
        boot: &str,
        agent: &str,
        primary: bool,
        active_stage: &str,
    ) -> (String, String) {
        let matches_agent =
            |path: &str| (primary && path == "/agent/root") || (!agent.is_empty() && path == agent);
        if let Target::Agent(owner_boot, owner_path) = self.desktop.owner.get_untracked()
            && owner_boot == boot
            && matches_agent(&owner_path)
        {
            return (self.draft.get_untracked(), active_stage.to_string());
        }
        self.desktop.drafts.with_untracked(|map| {
            for (target, draft) in map {
                if let Target::Agent(t_boot, t_path) = target
                    && t_boot == boot
                    && matches_agent(t_path)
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
            if matches!(target, Target::RestoringSlot(_)) {
                self.dismiss(id, true);
            } else {
                self.desktop.board.update(|b| b.dismiss(id, true));
            }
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
                        | Target::Record(..)
                        | Target::Diff(_)
                        | Target::Blank(_)
                        | Target::Monitor
                        | Target::Settings
                        | Target::Quartermaster
                        | Target::Memory
                        | Target::ExternalWindow(_)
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
        let scope = crate::canvas::target_scope_key(&target);
        let (text, parked_chips) = self.recover_observation(&scope, body);
        let draft = Draft {
            text,
            mounts,
            parked_chips,
            ..Default::default()
        };
        let occupied = self
            .composer_chips
            .with_untracked(|all| all.has_any(&scope))
            || self
                .desktop
                .drafts
                .with_untracked(|m| m.get(&target).is_some_and(Draft::occupied));
        if occupied {
            self.desktop.park(target, draft);
            return;
        }
        if let Some(chips) = draft.parked_chips {
            self.composer_chips.update(|all| {
                all.exchange(&scope, Some(chips));
            });
        }
        self.desktop.drafts.update(|m| {
            let saved = m.entry(target).or_default();
            saved.text = draft.text;
            saved.mounts = draft.mounts;
        });
    }

    pub(crate) fn park_missed_steer(&self, key: String, agent: String, text: String) {
        // A later submission chooses its own mounts.
        let target = Target::Agent(key, agent);
        let (text, parked_chips) =
            self.recover_observation(&crate::canvas::target_scope_key(&target), text);
        self.desktop.parked.update(|all| {
            all.entry(target).or_default().push_front(Draft {
                text,
                parked_chips,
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
            let scope = crate::canvas::target_scope_key(&target);
            let mut parked_chips = None;
            self.composer_chips
                .update(|c| parked_chips = c.exchange(&scope, draft.parked_chips));
            self.desktop.park(
                target,
                Draft {
                    text: self.draft.get_untracked(),
                    parked_chips,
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
        if matches!(current_scope, scope::MachineScope::All) {
            return;
        }
        if !untracked(|| scope::tile_matches_scope(*self, target, &current_scope)) {
            self.desktop.scope.set(scope::MachineScope::All);
        }
    }
    pub(crate) fn open_tile(&self, target: Target, another: bool) {
        let source = self.desktop.board.with_untracked(|b| b.active);
        self.open_tile_from(source, target, another);
    }
    fn open_tile_from(&self, source: Option<Id>, mut target: Target, another: bool) {
        if let Target::Agent(key, path) = &mut target
            && path == "/agent/root"
            && let Some(root) = self
                .instances
                .with_untracked(|list| {
                    list.iter()
                        .find(|i| i.key() == key)
                        .map(|i| i.snap.root_agent.clone())
                })
                .filter(|root| !root.is_empty())
        {
            *path = root;
        }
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
        let target = d
            .board
            .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()));
        if target != Some(Target::Monitor)
            && untracked(|| d.monitor_visit().is_none_or(|id| d.active_id() != Some(id)))
        {
            d.monitor_return.set(None);
        }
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
            Some(
                Target::Monitor
                | Target::Record(..)
                | Target::Settings
                | Target::Quartermaster
                | Target::Memory
                | Target::Welcome,
            ) => {}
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
            Some(Target::ExternalWindow(wid)) => external_window::on_tile_focus(&wid),
            Some(Target::Blank(_)) => self.release_work_focus(),
            _ => self.clear_focus(),
        }
        if reveal {
            d.reveal.update(|n| *n += 1);
        }
    }
    pub(crate) fn desktop_shortcuts_blocked(&self) -> bool {
        self.desktop.point.with_untracked(Option::is_some)
            || self.confirm_quit.get_untracked()
            || self.confirm_action.with_untracked(Option::is_some)
            || self.open_prompt.with_untracked(Option::is_some)
            || self.desktop.delegation.get_untracked()
            || self.desktop.scope_open.get_untracked()
            || self.workstream_form_open.get_untracked()
            || self.mount_picker_open.get_untracked()
            || self.palette_open.get_untracked()
            || self.yield_inspect_open.get_untracked()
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
        if surface::target(*self, id) == Target::Monitor {
            self.close_monitor();
            return;
        }
        if self
            .desktop
            .board
            .with_untracked(|b| b.tile(id).is_some_and(|t| t.target == Target::Welcome))
        {
            self.finish_welcome();
            return;
        }
        if let Target::RestoringSlot(slot) = surface::target(*self, id) {
            return self.request_dismiss_slot(&slot, false);
        }
        if let Target::ExternalWindow(wid) = surface::target(*self, id) {
            external_window::dismiss_window(&wid);
            self.dismiss(id, true);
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
        if has_blank_text
            || has_draft_chips
            || self
                .desktop
                .blank_mounts
                .with_untracked(|m| m.get(&id).is_some_and(|v| !v.is_empty()))
        {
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
            if target == Target::Monitor {
                self.remember_monitor_origin();
            }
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
            self.desktop.blank_mounts.update(|m| {
                m.remove(&id);
            });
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
    pub(crate) fn live_agent(&self, key: &str, path: &str) -> Option<String> {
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
            self.open_agent(key.to_owned(), path);
        } else {
            self.toast
                .set(Some(("Agent no longer available".into(), false)));
        }
    }

    pub(crate) fn open_agent(&self, key: String, path: String) {
        self.open_tile(Target::Agent(key, path), false);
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
    let searching = store.palette_query.with(|q| !q.trim().is_empty());
    let visible = scope::ScopeMatcher::for_store(store);
    store.desktop.board.with(|b| {
        b.tiles
            .iter()
            .filter(|tile| searching || visible.matches(&tile.target))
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
mod desktop_tests;
#[cfg(test)]
mod product_gate;
#[cfg(test)]
mod tests;
