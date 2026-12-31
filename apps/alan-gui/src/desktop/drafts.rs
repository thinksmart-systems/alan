//! Editing addresses a draft in place. Only the keyboard and reading controls move.
use super::*;

pub(crate) struct DraftField<T: 'static> {
    owner: Signal<Target>,
    board: Signal<Board>,
    drafts: Signal<HashMap<Target, Draft>>,
    blank: Signal<HashMap<Id, T>>,
    bound_blank: Option<Id>,
    read: fn(&Draft) -> &T,
    write: fn(&mut Draft) -> &mut T,
}

impl<T> Copy for DraftField<T> {}
impl<T> Clone for DraftField<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Desktop {
    pub(crate) fn text(self) -> DraftField<String> {
        self.field(self.blank_text, |d| &d.text, |d| &mut d.text)
    }

    pub(crate) fn mounts(self) -> DraftField<Vec<MountChip>> {
        self.field(self.blank_mounts, |d| &d.mounts, |d| &mut d.mounts)
    }

    fn field<T>(
        self,
        blank: Signal<HashMap<Id, T>>,
        read: fn(&Draft) -> &T,
        write: fn(&mut Draft) -> &mut T,
    ) -> DraftField<T> {
        DraftField {
            owner: self.owner,
            board: self.board,
            drafts: self.drafts,
            blank,
            bound_blank: None,
            read,
            write,
        }
    }
}

impl<T: Clone + Default> DraftField<T> {
    fn blank_id(self, owner: &Target) -> Option<Id> {
        if let Some(id) = self.bound_blank {
            return Some(id);
        }
        if owner != &Target::Home {
            return None;
        }
        self.board.with(|b| {
            let id = b.active?;
            matches!(b.tile(id)?.target, Target::Blank(_)).then_some(id)
        })
    }

    pub(crate) fn scope(self) -> Option<String> {
        let owner = self.owner.get();
        if owner == Target::Home {
            return self.blank_id(&owner).map(crate::canvas::draft_scope_key);
        }
        Some(crate::canvas::target_scope_key(&owner))
    }

    pub(crate) fn with<R>(self, f: impl FnOnce(&T) -> R) -> R {
        let owner = self.owner.get();
        if let Some(id) = self.blank_id(&owner) {
            return self.blank.with(|m| match m.get(&id) {
                Some(value) => f(value),
                None => f(&T::default()),
            });
        }
        self.drafts.with(|m| match m.get(&owner) {
            Some(draft) => f((self.read)(draft)),
            None => f(&T::default()),
        })
    }

    pub(crate) fn with_untracked<R>(self, f: impl FnOnce(&T) -> R) -> R {
        untracked(|| self.with(f))
    }
    pub(crate) fn get(self) -> T {
        self.with(Clone::clone)
    }
    pub(crate) fn get_untracked(self) -> T {
        self.with_untracked(Clone::clone)
    }
    pub(crate) fn try_get(self) -> Option<T> {
        self.owner.try_get()?;
        Some(self.get())
    }

    pub(crate) fn update(self, f: impl FnOnce(&mut T)) {
        let owner = self.owner.get_untracked();
        if let Some(id) = untracked(|| self.blank_id(&owner)) {
            if self.bound_blank.is_some()
                && !self.board.with_untracked(|b| {
                    b.tile(id)
                        .is_some_and(|t| matches!(t.target, Target::Blank(_)) && !t.starting)
                })
            {
                return;
            }
            self.blank.update(|m| f(m.entry(id).or_default()));
        } else {
            self.drafts
                .update(|m| f((self.write)(m.entry(owner).or_default())));
        }
    }
    pub(crate) fn set(self, value: T) {
        self.update(|v| *v = value);
    }
}

pub(super) fn switch(store: Store, next: &Target) {
    let d = store.desktop;
    let prev = d.owner.get_untracked();
    if &prev != next {
        if prev != Target::Home
            && prev.boot().is_none_or(|key| {
                store
                    .instances
                    .with_untracked(|list| list.iter().any(|i| i.key() == key))
            })
        {
            let tape = crate::tape_view::Reading::save(store);
            d.drafts.update(|m| {
                let draft = m.entry(prev.clone()).or_default();
                draft.stage = store.stage_tab.get_untracked();
                draft.tape = tape;
            });
        }
        let saved = d
            .drafts
            .with_untracked(|m| m.get(next).map(|d| (d.stage, d.tape.clone())));
        // Keep the launch tab only on first entry. An empty machine filter
        // also visits Home, but a returning tile already owns a tab.
        let restore_stage = prev != Target::Home || saved.is_some();
        let (stage, tape) = saved.unwrap_or_default();
        if restore_stage {
            store.stage_tab.set(stage);
        }
        // An explicit visit carries the reviewed answer to its owner. Monitor
        // revalidates the entire request when the destination snapshot arrives.
        let visiting_owner = store.yield_selection.with_untracked(|selected| {
            matches!((next, selected), (Target::Agent(boot, path), Some(shown))
                if boot == &shown.key && path == &shown.agent)
        });
        if !visiting_owner {
            store.answer_draft.set(String::new());
        }
        tape.restore(store);
    }
}

impl Draft {
    pub(super) fn occupied(&self) -> bool {
        !self.text.is_empty() || !self.mounts.is_empty() || self.parked_chips.is_some()
    }
}

impl Store {
    // A visible strip and its drop, toggle and remove handlers must keep
    // addressing the rendered tile even when another editor owns the keyboard.
    pub(super) fn blank_mount_store(mut self, id: Id) -> Self {
        self.mount_chips.bound_blank = Some(id);
        self
    }

    pub(crate) fn editing_tile(&self, id: Id) -> bool {
        untracked(|| {
            surface::owns_canvas(*self, id) && self.desktop.owner.get_untracked() == current(*self)
        })
    }

    pub(crate) fn draft_ready(&self) -> bool {
        if self.with_focused_untracked(|i| i.link == crate::state::Link::Live && !i.snap_current())
            == Some(true)
            || self.desktop.owner.get_untracked() != untracked(|| current(*self))
        {
            self.toast.set(Some((
                "Draft kept. Send again when this Agent is ready.".into(),
                false,
            )));
            return false;
        }
        true
    }

    // Root and project aliases may resolve after either editor has been used.
    // Move text, mounts and inline references together, parking a conflicting draft.
    pub(crate) fn rebind(&self, alias: Target, target: &Target) {
        if &alias == target {
            return;
        }
        let d = self.desktop;
        let follows = d.owner.get_untracked() == alias;
        d.parked.update(|m| {
            if let Some(drafts) = m.remove(&alias) {
                m.entry(target.clone()).or_default().extend(drafts);
            }
        });
        let from = crate::canvas::target_scope_key(&alias);
        let to = crate::canvas::target_scope_key(target);
        let mut incoming = None;
        if self.composer_chips.with_untracked(|all| all.has_any(&from)) {
            self.composer_chips
                .update(|all| incoming = all.exchange(&from, None));
        }
        let occupied = self.composer_chips.with_untracked(|all| all.has_any(&to));
        d.drafts.update(|m| {
            let old = m.remove(&alias);
            if old.is_none() && incoming.is_none() {
                return;
            }
            let mut draft = old.unwrap_or_default();
            draft.parked_chips = incoming;
            if occupied || m.get(target).is_some_and(Draft::occupied) {
                if !follows || !draft.occupied() {
                    d.park(target.clone(), draft);
                    return;
                }
            } else if m.contains_key(target) && !draft.occupied() && !follows {
                return;
            }
            let next = draft.parked_chips.take();
            let mut previous = m.insert(target.clone(), draft).unwrap_or_default();
            if occupied || next.is_some() {
                self.composer_chips
                    .update(|all| previous.parked_chips = all.exchange(&to, next));
            }
            d.park(target.clone(), previous);
        });
        if follows {
            d.owner.set(target.clone());
        }
        if untracked(|| d.contains(&alias)) {
            d.board.update(|b| {
                for tile in &mut b.tiles {
                    if tile.target == alias {
                        tile.target = target.clone();
                    }
                }
                b.coalesce_agent(target);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_and_recovery_never_move_draft_contents_through_focus() {
        let (mut app, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install(store);
            (view(), store)
        });
        let agent = |key: &str| Target::Agent(key.into(), "/agent/8".into());
        app.with_agent(move |_| {
            let instance = crate::agent_bridge::tests::mock_live_instance;
            store.instances.set(vec![
                instance("a", "/agent/8", "/agent/8"),
                instance("b", "/agent/8", "/agent/8"),
            ]);
            store.select_instance("a");
        });
        app.with_agent(move |_| {
            store.draft.set("A".into());
            store.add_mount_chip("/a".into(), false);
            assert_eq!(store.desktop.drafts.get()[&agent("a")].text, "A");
            store.select_instance("b");
        });
        app.with_agent(move |_| {
            assert!(store.draft.get().is_empty());
            assert!(store.mount_chips.get().is_empty());
            store.draft.set("B".into());
            store.restore_draft(agent("a"), "failed A".into(), Vec::new());
            let drafts = store.desktop.drafts.get();
            assert_eq!(drafts[&agent("a")].text, "A");
            assert_eq!(drafts[&agent("b")].text, "B");
            store.select_instance("a");
        });
        app.with_agent(move |_| {
            assert_eq!(store.draft.get(), "A");
            assert_eq!(
                store.mount_chips.get()[0].path,
                std::path::PathBuf::from("/a")
            );
            store.next_draft();
            assert_eq!(store.draft.get(), "failed A");
            assert_eq!(store.desktop.drafts.get()[&agent("b")].text, "B");
        });
    }

    #[test]
    fn a_late_editor_callback_cannot_write_or_send_for_the_new_target() {
        let (mut app, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install(store);
            (view(), store)
        });
        app.with_agent(move |_| {
            let mock = crate::agent_bridge::tests::mock_live_instance;
            store.instances.set(vec![
                mock("first", "/agent/8", "/agent/8"),
                mock("second", "/agent/8", "/agent/8"),
            ]);
            store.select_instance("first");
        });
        let first = app.with_agent(move |_| {
            let id = store.desktop.active_id().unwrap();
            assert!(store.editing_tile(id));
            store.draft.set("first".into());
            store.select_instance("second");
            id
        });
        app.with_agent(move |_| {
            store.draft.set("second".into());
            assert!(!store.editing_tile(first));
            let mut intents = store.record_intents();
            store.instances.update(|list| list[1].snapshot_epoch += 1);
            store.submit(false);
            assert!(intents.try_recv().is_err());
            assert_eq!(store.draft.get(), "second");
            store.activate(first);
        });
        app.with_agent(move |_| assert_eq!(store.draft.get(), "first"));
    }

    #[test]
    fn resolving_root_moves_its_references_and_parks_the_other_set() {
        let (mut app, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        app.with_agent(move |_| {
            let alias = Target::Agent("a".into(), "/agent/root".into());
            let pid = Target::Agent("a".into(), "/agent/8".into());
            let from = crate::canvas::target_scope_key(&alias);
            let to = crate::canvas::target_scope_key(&pid);
            store.desktop.owner.set(alias.clone());
            store.composer_chips.update(|all| {
                all.add_reference(&from, "@/mnt/keep".into(), String::new());
                all.add_reference(&to, "@/mnt/other".into(), String::new());
            });
            store.rebind(alias, &pid);
            assert_eq!(store.parked_count(), 1);
            store.composer_chips.with(|all| {
                assert!(!all.has_any(&from));
                assert_eq!(all.references(&to).len(), 1);
                assert_eq!(all.references(&to)[0].reference, "@/mnt/keep");
            });
        });
    }

    #[test]
    fn unbound_tiles_in_the_same_environment_have_independent_mounts() {
        let (mut app, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install(store);
            (view(), store)
        });
        app.with_agent(move |_| {
            store.new_view();
            let first = store.desktop.active_id().unwrap();
            store.add_mount_chip("/one".into(), false);
            store.new_view();
            assert!(store.mount_chips.get().is_empty());
            let second = store.desktop.active_id().unwrap();
            assert_eq!(
                crate::canvas::live_scope_key(store),
                crate::canvas::draft_scope_key(second)
            );
            store.add_mount_chip("/two".into(), false);
            store.activate(first);
            let mounts = store.mount_chips.get();
            assert_eq!(mounts.len(), 1);
            assert_eq!(mounts[0].path, std::path::PathBuf::from("/one"));
            store.dismiss(second, true);
            assert!(!store.desktop.blank_mounts.get().contains_key(&second));
            assert_eq!(store.mount_chips.get(), mounts);
        });
    }
}

#[test]
fn visible_blank_mounts_follow_the_rendered_tile() {
    use super::product_gate::{find_press, panel_text};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let (mut app, (store, first, second, a, b)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        store.new_view();
        let first = store.desktop.active_id().unwrap();
        store.new_view();
        let second = store.desktop.active_id().unwrap();
        let a = element_ref();
        let b = element_ref();
        let root = view()
            .child(
                view()
                    .element_ref(&a)
                    .child(super::blank::render(store, first)),
            )
            .child(
                view()
                    .element_ref(&b)
                    .child(super::blank::render(store, second)),
            );
        (root, (store, first, second, a, b))
    });
    app.with_agent(move |_| {
        store.activate(first);
        store.add_mount_chip("/one-folder".into(), false);
        store.activate(second);
        store.add_mount_chip("/two-folder".into(), false);
    });
    app.core_mut().remount();
    let toggle = find_press(&mut app, "one-folder", 0);
    let check = |app: &mut nsh_ui_sdk::AgentCoreHarness| {
        let left = panel_text(app, a);
        let right = panel_text(app, b);
        assert!(
            left.contains("one-folder") && !left.contains("two-folder"),
            "{left}"
        );
        assert!(
            right.contains("two-folder") && !right.contains("one-folder"),
            "{right}"
        );
    };
    check(&mut app);
    toggle(&mut app);
    app.with_agent(move |_| {
        assert!(!store.mount_chips.get()[0].read_write);
        store.activate(first);
        assert!(store.mount_chips.get()[0].read_write);
    });
    check(&mut app);
    app.with_agent(move |_| {
        let background = store.blank_mount_store(second);
        background.remove_mount_chip(std::path::Path::new("/two-folder"));
        crate::canvas::handle_dropped_files(background, &["file:///third".into()]);
        assert_eq!(background.mount_chips.get()[0].display_name(), "third");
        assert_eq!(store.mount_chips.get()[0].display_name(), "one-folder");
        store.dismiss(second, true);
        crate::canvas::handle_dropped_files(background, &["file:///late".into()]);
        assert!(!store.desktop.blank_mounts.get().contains_key(&second));
        assert_eq!(store.mount_chips.get().len(), 1);
    });
}
