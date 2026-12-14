//! A blank view carries a reference only. Drafts belong to the tile until the
//! user explicitly chooses an operation. Neither a PID nor grants are copied.
use super::{Id, Store, Target, current, instance, layout::Environment};
use crate::{
    components::*,
    state::{ConfirmedSubmitTarget, Link},
};
use nsh_core::{
    element::input,
    keymap::{OverFocused, When},
    prelude::*,
};
use serde_json::{Value, json};

pub(super) fn identity(id: Id, env: &Environment) -> Value {
    let environment = match env {
        Environment::Boot(k) => json!({"boot_id":k}),
        Environment::Project(k) => json!({"project_key":k}),
        Environment::Home => Value::Null,
    };
    json!({"kind":"blank","tile_id":id,"environment":environment})
}

pub(super) fn label(store: Store, env: &Environment) -> String {
    match env {
        Environment::Home => "Alan".into(),
        Environment::Boot(k) => instance(store, k)
            .map(|i| format!("{} · {}", i.label(), i.candidate.short_id()))
            .unwrap_or_else(|| "Offline".into()),
        Environment::Project(k) => store.projects.with(|list| {
            list.iter()
                .find(|p| &p.project_key == k)
                .map(|p| p.display_name())
                .unwrap_or_else(|| "Unavailable".into())
        }),
    }
}

impl Store {
    pub(crate) fn new_view(&self) {
        let source = self
            .desktop
            .board
            .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()))
            .unwrap_or_else(|| current(*self));
        let env = match source {
            Target::Agent(k, _) | Target::Namespace(k) => Environment::Boot(k),
            Target::Project(k) => Environment::Project(k),
            Target::Blank(e) => e,
            Target::Home | Target::Settings => Environment::Home,
        };
        self.open_tile(Target::Blank(env), true);
    }

    pub(crate) fn leave_blank(&self) {
        self.desktop.board.update(|b| {
            if matches!(
                b.active.and_then(|id| b.tile(id)).map(|t| &t.target),
                Some(Target::Blank(_))
            ) {
                b.active = None;
            }
        });
    }

    fn ask_from_view(&self, id: Id) -> Result<(), String> {
        if self.quitting.get_untracked() {
            return Err("Alan is stopping".into());
        }
        let d = self.desktop;
        let env = d
            .board
            .with_untracked(|b| {
                let tile = b.tile(id)?;
                match &tile.target {
                    Target::Blank(env) if !tile.hidden && b.active == Some(id) && !b.overview => {
                        Some(env.clone())
                    }
                    _ => None,
                }
            })
            .ok_or("Select this view before sending")?;
        let body = d
            .blank_text
            .with_untracked(|m| m.get(&id).cloned())
            .unwrap_or_default();
        if body.trim().is_empty() {
            return Err("Enter a question or command".into());
        }
        crate::model::parse_submission_intent(&body)?;
        match env {
            Environment::Home => return Err("Open a project first".into()),
            Environment::Project(project_key) => {
                self.submit_confirmed(
                    ConfirmedSubmitTarget::Project {
                        project_key: project_key.clone(),
                    },
                    body,
                    false,
                    vec![],
                )?;
                self.open_tile(Target::Project(project_key), false);
            }
            Environment::Boot(key) => {
                let agent = instance(*self, &key)
                    .filter(|i| i.link == Link::Live)
                    .map(|i| i.snap.root_agent)
                    .filter(|path| {
                        path.strip_prefix("/agent/")
                            .and_then(|p| p.parse::<u64>().ok())
                            .is_some_and(|p| p > 0)
                    })
                    .ok_or("This environment is offline. Your draft is still here.")?;
                self.open_agent(key.clone(), agent.clone(), false);
                if !self.queue_first_input(key, agent, body) {
                    self.activate(id);
                    return Err("Alan unavailable. Your draft is still here.".into());
                }
            }
        }
        self.dismiss(id, true);
        Ok(())
    }
}

pub(super) fn render(store: Store, id: Id, env: Environment) -> View {
    let d = store.desktop;
    let active = move || d.board.with(|b| b.active == Some(id) && !b.overview);
    let mut panel = column().p(px(20.)).gap(px(12.));
    if env != Environment::Home {
        let submit = move || {
            if let Err(message) = store.ask_from_view(id) {
                store.toast.set(Some((message, false)));
            }
        };
        on_key_with(
            "mod+enter",
            KeyOptions {
                when: When::Always,
                over_focused: OverFocused::Always,
                ..Default::default()
            },
            move |_| {
                let blocked = store.confirm_quit.get_untracked()
                    || store.confirm_action.with_untracked(Option::is_some)
                    || store.desktop.delegation.get_untracked()
                    || store.mount_picker_open.get_untracked()
                    || store.open_prompt.with_untracked(Option::is_some)
                    || store.palette_open.get_untracked()
                    || store.settings_open.get_untracked();
                if active() && !blocked {
                    submit();
                }
            },
        );
        let heading = move || format!("Ask Alan · {}", label(store, &env));
        panel = panel
            .child(body(heading).font_weight(FontWeight::SEMIBOLD))
            .child(when(active, move || {
                column()
                    .gap(px(10.))
                    .child(
                        view()
                            .p(px(10.))
                            .border_1()
                            .border_color(ink::line_strong())
                            .child(
                                input()
                                    .multiline(true)
                                    .submit_behavior(SubmitBehavior::Submit)
                                    .auto_focus(true)
                                    .placeholder("What would you like to do? (Enter to send, ⇧Enter for newline)")
                                    .text_size(px(ts::BODY))
                                    .h(px(100.))
                                    .value(move || {
                                        d.blank_text
                                            .with(|m| m.get(&id).cloned().unwrap_or_default())
                                    })
                                    .on_change(move |s: &str| {
                                        d.blank_text.update(|m| {
                                            m.insert(id, s.to_owned());
                                        })
                                    })
                                    .on_submit(move |_: &str| submit()),
                            ),
                    )
                    .child(row().justify_end().child(button(
                        "Send →",
                        Tone::Primary,
                        submit,
                    )))
            }))
            .child(when(
                move || !active(),
                move || button("Continue draft", Tone::Quiet, move || store.activate(id)),
            ));
    } else {
        panel = panel
            .child(body("Where would you like to work?").font_weight(FontWeight::SEMIBOLD))
            .child(button("Open project…", Tone::Quiet, move || {
                store.pick_project()
            }))
            .child(button("Quick Chat", Tone::Quiet, move || {
                store.open_scratchpad()
            }));
    }
    panel.child(button(
        "Find existing work    ⌘K",
        Tone::Quiet,
        move || store.quick(""),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_views_share_only_an_environment_and_keep_separate_drafts() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let d = store.desktop;
            d.board.update(|b| {
                b.open(Target::Agent("original".into(), "/agent/9".into()), false);
            });
            store.new_view();
            let a = store.focus_view();
            let first = a["tile_id"].as_u64().unwrap();
            assert_eq!(
                a,
                json!({"kind":"blank","tile_id":first,"environment":{"boot_id":"original"}})
            );
            d.blank_text.update(|m| {
                m.insert(first, "!pwd".into());
            });
            store.new_view();
            let second = store.focus_view()["tile_id"].as_u64().unwrap();
            assert_ne!(first, second);
            assert!(store.focused().is_none() && store.selected_project.get().is_none());
            assert!(store.instances.get().is_empty() && store.waking_projects.get().is_empty());
            assert!(store.ask_from_view(first).is_err());
            assert!(store.ask_from_view(second).is_err());
            store.dismiss(second, false);
            assert_eq!(store.focus_view(), a);
            assert!(store.ask_from_view(first).unwrap_err().contains("offline"));
            assert_eq!(d.blank_text.get()[&first], "!pwd");
            store.activate(second);
            store.dismiss(first, true);
            assert!(d.blank_text.get().is_empty());
            store.leave_blank();
            assert_eq!(store.focus_view()["kind"], "home");
        });
    }
}
