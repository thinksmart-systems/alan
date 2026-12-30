use super::*;
use crate::desktop::agents_monitor::AgentEntry;

pub(super) fn destinations_for_key(
    store: Store,
    key: String,
    list: View,
    close: Option<Signal<bool>>,
    max_height: impl Fn() -> f32 + 'static,
) -> View {
    let Some(path) = store.desktop.pages.with_untracked(|pages| {
        let p = pages.get(&key)?;
        Some(p.path.clone())
    }) else {
        return list;
    };
    let origin = store.reference_origin(&key).map(|(_, t)| t);
    let original = origin.clone();
    let allowed = signal(None);
    let rx = store.reference_targets(&key, path, None);
    spawn(async move {
        let _ = allowed.try_set(Some(rx.await.unwrap_or_default()));
    });
    let k = key.clone();
    let choices = move || {
        let Some(paths) = allowed.get() else {
            return Vec::new();
        };
        store.instances.with(|list| {
            let Some(i) = list.iter().find(|i| i.key() == k) else {
                return Vec::new();
            };
            let mut entries = store.desktop.agent_rows(std::slice::from_ref(i));
            entries.retain(|e| paths.contains(&e.agent_path));
            entries.sort_by_key(|e| {
                origin
                    .as_ref()
                    .is_none_or(|t| !matches!(t, Target::Agent(_, a) if a == &e.agent_path))
            });
            entries
        })
    };
    let choices = computed(choices);
    let row_item = || {
        row()
            .gap(px(8.))
            .px(px(10.))
            .h(px(34.))
            .rounded(px(R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(ink::accent_wash()))
    };
    let context_key = key.clone();
    list.child(
        column()
            .px(px(10.))
            .py(px(7.))
            .gap(px(4.))
            .child(group_label("Choose a chat for this file path"))
            .child(
                mono_small(move || {
                    store.desktop.pages.with(|m| {
                        m.get(&context_key)
                            .map(|p| {
                                let reference = p.reference();
                                reference.rsplit('/').next().unwrap_or_default().to_owned()
                            })
                            .unwrap_or_default()
                    })
                })
                .truncate(),
            ),
    )
    .child(divider_h())
    .child(when(
        move || choices.with(Vec::is_empty),
        move || {
            row().px(px(10.)).h(px(32.)).child(small(move || {
                if allowed.with(Option::is_none) {
                    "Checking access…"
                } else {
                    "No open chat has access to this file"
                }
            }))
        },
    ))
    .child(
        scroll()
            .max_h(move || px((max_height() - 96.0).clamp(80.0, 238.0)))
            .child(column().gap(px(0.)).child(each(
                move || choices.get(),
                |e: &AgentEntry| e.row_key(),
                move |e, _| {
                    let e = e.get();
                    let target = Target::Agent(e.instance_key.clone(), e.agent_path);
                    let selected = original.as_ref() == Some(&target);
                    let name = if e.path_badge == "root" {
                        crate::desktop::surface::topic(store, &target)
                    } else {
                        e.title
                    };
                    let item_label = format!("Add file path to a message in {name}");
                    row_item()
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label(item_label)
                        .on_press(move || {
                            if let Some(sig) = close {
                                let _ = sig.try_set(false);
                            }
                            store.add_reference(&e.instance_key, Some(target.clone()))
                        })
                        .child(
                            small(if selected { "✓" } else { "" })
                                .w(px(12.))
                                .text_color(ink::accent),
                        )
                        .child(body(name).truncate().min_w(px(0.)))
                        .child(mono_small(e.path_badge).text_color(ink::muted))
                        .child(view().flex_1())
                        .child(small(e.state.label()).text_color(ink::muted))
                },
            ))),
    )
    .child(divider_h())
    .child(
        row_item()
            .accessible(true)
            .role(AccessibilityRole::Button)
            .label("New conversation")
            .on_press(move || {
                if let Some(sig) = close {
                    let _ = sig.try_set(false);
                }
                store.add_reference(&key, None)
            })
            .child(body("+").w(px(12.)).text_color(ink::accent))
            .child(body("New conversation").text_color(ink::accent))
            .child(view().flex_1())
            .child(small("Path only").text_color(ink::muted)),
    )
}

impl Store {
    pub(in crate::desktop) fn reference_targets(
        &self,
        key: &str,
        path: String,
        agent: Option<String>,
    ) -> tokio::sync::oneshot::Receiver<Vec<String>> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(Intent::ReferenceTargets {
            key: key.to_owned(),
            path,
            agent,
            reply,
        });
        rx
    }

    pub(in crate::desktop) fn ask_alan(&self) {
        let Some(Target::Namespace(key)) = self.active_target() else {
            return;
        };
        let source = self.reference_origin(&key);
        self.add_reference(&key, source.map(|(_, t)| t));
    }

    fn reference_origin(&self, key: &str) -> Option<(u64, Target)> {
        self.desktop
            .pages
            .with_untracked(|pages| pages.get(key)?.source.clone())
            .filter(|(id, t)| {
                self.desktop
                    .board
                    .with_untracked(|b| b.tile(*id).is_some_and(|z| &z.target == t))
            })
    }

    pub(super) fn add_reference(&self, key: &str, target: Option<Target>) {
        self.desktop.menu.set(None);
        if self.desktop_shortcuts_blocked() {
            return;
        }
        if self.active_target() != Some(Target::Namespace(key.into())) {
            return;
        }
        let Some((path, reference, preview)) = self.desktop.pages.with_untracked(|pages| {
            let page = pages.get(key)?;
            page.can_reference().then(|| {
                let preview = match &page.content {
                    PageContent::File(f) => {
                        f.content.lines().take(3).collect::<Vec<_>>().join("\n")
                    }
                    _ => String::new(),
                };
                (page.path.clone(), page.reference(), preview)
            })
        }) else {
            return;
        };
        if !instance(*self, key).is_some_and(|i| i.link == Link::Live) {
            self.toast
                .set(Some(("Reconnect before adding a file path".into(), false)));
            return;
        }
        let Some(target) = target else {
            self.new_view();
            if let Some(id) = self.desktop.board.with_untracked(|b| {
                b.active.filter(|id| {
                    b.tile(*id)
                        .is_some_and(|t| matches!(t.target, Target::Blank(_)))
                })
            }) {
                let scope = crate::canvas::draft_scope_key(id);
                self.composer_chips.update(|c| {
                    c.add_reference(&scope, reference, preview);
                });
            }
            return;
        };
        let store = *self;
        let key = key.to_owned();
        let Target::Agent(boot, agent) = &target else {
            return;
        };
        if boot != &key {
            return;
        }
        let agent = agent.clone();
        let rx = self.reference_targets(&key, path, Some(agent.clone()));
        crate::state::spawn_detached(async move {
            let eligible = rx.await.unwrap_or_default();
            if store.desktop_shortcuts_blocked()
                || store.active_target() != Some(Target::Namespace(key.clone()))
                || !store.desktop.pages.with_untracked(|pages| {
                    pages
                        .get(&key)
                        .is_some_and(|p| p.can_reference() && p.reference() == reference)
                })
            {
                return;
            }
            if !eligible.contains(&agent) || store.live_agent(&key, &agent).is_none() {
                store.toast.set(Some((
                    "Can’t add this path. The chat closed or the file is no longer available."
                        .into(),
                    false,
                )));
                return;
            }
            store.append_reference(&key, target, reference, preview);
        });
    }

    fn append_reference(&self, key: &str, target: Target, reference: String, preview: String) {
        let current = self.desktop.owner.get_untracked() == target;
        let draft = if current {
            self.draft.get_untracked()
        } else {
            self.desktop
                .drafts
                .with_untracked(|m| m.get(&target).map(|d| d.text.clone()).unwrap_or_default())
        };
        if crate::canvas::is_composer_command(&draft) {
            self.toast.set(Some((
                "Finish the command before adding a file path".into(),
                false,
            )));
            return;
        }
        let scope = crate::canvas::target_scope_key(&target);
        self.composer_chips.update(|c| {
            c.add_reference(&scope, reference, preview);
        });
        if let Some((id, _)) = self.reference_origin(key).filter(|(_, t)| t == &target) {
            self.activate_tab(id, StageTab::Conversation);
        } else {
            self.set_target_stage(target.clone(), StageTab::Conversation);
            self.open_tile(target, false);
        }
    }
}
