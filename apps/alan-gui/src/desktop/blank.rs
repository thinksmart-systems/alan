//! A blank view carries a reference only. Drafts belong to the tile until the
//! user explicitly chooses an operation. Neither a PID nor grants are copied.
use super::{Id, Store, Target, current, instance, layout::Environment};
use crate::{
    components::*,
    state::{ConfirmedSubmitTarget, Link, ProjectAction},
};
use nsh_core::{
    element::input,
    file_dialog::OpenDialog,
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
    pub(crate) fn default_profile(&self) -> Option<String> {
        self.routing.with(|r| {
            r.as_ref()?
                .connections
                .iter()
                .find_map(|s| s.strip_prefix("default_profile: ").map(str::to_owned))
        })
    }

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

    pub(crate) fn recover_blank(&self, body: String) {
        let d = self.desktop;
        d.board.update(|b| {
            let id = b.open(Target::Blank(Environment::Home), true);
            d.blank_text.update(|m| {
                m.insert(id, body);
            });
        });
        self.activate_selected();
    }

    /// Pick a project directory via the native macOS folder sheet, then bind
    /// and enter its workspace immediately (launching the host lazily on first prompt).
    pub fn pick_project(&self) {
        self.pick_project_for(ProjectAction::Select);
    }

    pub(crate) fn pick_project_for(&self, action: ProjectAction) {
        let store = *self;
        crate::state::spawn_detached(async move {
            let mut dialog = OpenDialog::folders();
            let (title, label) = match action {
                ProjectAction::Draft(_) => ("Choose a project for this draft", "Review"),
                ProjectAction::Select => ("Open project in Alan", "Select"),
                ProjectAction::NewInstance => ("Start an independent Alan instance", "Start"),
            };
            dialog.title = Some(title.into());
            dialog.button_label = Some(label.into());
            if let Ok(Some(mut paths)) = pick_paths(dialog).await
                && let Some(dir) = paths.pop()
            {
                if let ProjectAction::Draft(_) = action {
                    let access = format!(
                        "{} will be saved as a project. Sending uses an attached instance or starts Alan with read and write access to this folder. Nothing is sent now.",
                        dir.display()
                    );
                    store.request_confirm("Use this project?", access, "Use project", move || {
                        store.bind_project_for(dir.clone(), action)
                    });
                } else {
                    store.bind_project_for(dir, action);
                }
            }
        });
    }

    pub(crate) fn set_draft_project(&self, id: Id, key: String, dir: std::path::PathBuf) {
        let boot = self.instances.with_untracked(|list| {
            crate::state::primary_instance_for_dir(list, &dir).map(|i| i.key().to_owned())
        });
        if let Some(boot) = boot {
            self.set_draft_environment(id, Environment::Boot(boot));
        } else if self.has_project_boot(&dir) {
            self.choosing_boot.set(Some((dir, Some(id))));
            self.quick("");
        } else {
            self.set_draft_environment(id, Environment::Project(key));
        }
    }

    pub(crate) fn set_draft_environment(&self, id: Id, env: Environment) {
        self.desktop.board.update(|b| {
            if let Some(tile) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id && matches!(t.target, Target::Blank(_)))
            {
                tile.target = Target::Blank(env);
            }
        })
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
            Environment::Home => self.start_scratchpad(Some(body))?,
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

// The website plate is white ink on black. Its luminance is the coverage
// of the same engraving on the desktop's light and dark paper.
pub(super) fn rabbit() -> View {
    use nsh_core::element::ImageSrc;
    static PLATE: std::sync::LazyLock<Option<ImageSrc>> = std::sync::LazyLock::new(|| {
        let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(include_bytes!(
            "../../../../website/src/assets/plates/rabbit-840.webp"
        )))
        .ok()?;
        let (w, h) = decoder.dimensions();
        let mut rgb = vec![0; decoder.output_buffer_size()?];
        decoder.read_image(&mut rgb).ok()?;
        let rgba = rgb
            .chunks_exact(if decoder.has_alpha() { 4 } else { 3 })
            .flat_map(|p| [255, 255, 255, p[0]])
            .collect::<Vec<u8>>();
        Some(ImageSrc::rgba(w, h, rgba))
    });
    match PLATE.as_ref() {
        Some(src) => view().child(image(src.clone()).w_full().h_full().tint_color(ink::accent)),
        None => view(),
    }
}

pub(super) fn render(store: Store, id: Id) -> View {
    use crate::state::SettingsTab;

    let d = store.desktop;
    let active = move || d.board.with(|b| b.active == Some(id) && !b.overview);
    let draft = move || {
        d.blank_text
            .with(|m| m.get(&id).cloned().unwrap_or_default())
    };
    let env = move || {
        d.board.with(|b| match b.tile(id).map(|t| &t.target) {
            Some(Target::Blank(e)) => e.clone(),
            _ => Environment::Home,
        })
    };
    let profile = move || store.default_profile();
    let connect = move || {
        !draft().trim_start().starts_with('!')
            && !matches!(env(), Environment::Boot(_))
            && profile().is_none()
    };
    let submit = move || {
        if !active()
            || store.confirm_quit.get_untracked()
            || store.confirm_action.with_untracked(Option::is_some)
            || d.delegation.get_untracked()
            || store.mount_picker_open.get_untracked()
            || store.open_prompt.with_untracked(Option::is_some)
            || store.palette_open.get_untracked()
            || store.settings_open.get_untracked()
            || d.menu.get_untracked().is_some()
        {
            return;
        }
        if connect() {
            store.open_settings_tab(SettingsTab::Routing);
        } else if let Err(message) = store.ask_from_view(id) {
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
        move |_| submit(),
    );
    let width = move || d.board.with(|b| b.tile(id).map_or(0., |t| b.width(t) - 9.));
    let wide = move || width() > 900.;
    let plate_width = move || (width() * 0.28).min(356.);
    let title_size = move || (width() * 0.03).clamp(29., ts::HERO);
    let editor = element_ref();
    let prefill = move |prompt: &'static str| {
        if !active() {
            store.activate(id);
        }
        if !draft().is_empty() {
            store.request_confirm("Replace this draft?", prompt, "Replace", move || {
                if active() {
                    d.blank_text.update(|m| {
                        m.insert(id, prompt.to_owned());
                    });
                    editor.focus();
                }
            });
            return;
        }
        d.blank_text.update(|m| {
            m.insert(id, prompt.to_owned());
        });
        editor.focus();
    };
    let starter = move |icon: &'static str,
                        name: &'static str,
                        detail: &'static str,
                        prompt: &'static str| {
        row()
            .h(px(42.))
            .px(px(4.))
            .cursor_pointer()
            .gap(px(14.))
            .hover(|s| s.bg(ink::hover()))
            .on_press(move || prefill(prompt))
            .child(glyph(icon))
            .child(body(name).text_size(px(14.)).letter_spacing(px(-0.08)))
            .child(view().flex_1())
            .child(small(detail).text_size(px(13.)))
    };
    let intro = column()
        .min_w(px(0.))
        .max_w(px(606.))
        .gap(px(0.))
        .child(
            row().gap(px(10.))
                .child(view().w(px(22.)).h(px(2.)).bg(ink::accent))
                .child(
                    text("ALAN AGENT")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(ts::CAPTION))
                        .letter_spacing(px(1.28))
                        .text_color(ink::accent),
                ),
        )
        .child(
            view().mt(px(14.5)).mb(px(20.5)).child(
                text("What are we working on?")
                    .font_weight(FontWeight(610))
                    .text_color(ink::text)
                    .text_size(move || px(title_size()))
                    .line_height(move || px(title_size()*1.15))
                    .letter_spacing(move || px(-0.031*title_size())),
            ),
        )
        .child(
            column()
                .gap(px(0.))
                .border_1()
                .border_color(move || {
                    if active() {
                        ink::accent()
                    } else {
                        ink::line_strong()
                    }
                })
                .bg(ink::card)
                .child(when(active, move || {
                    view().px(px(16.)).pt(px(18.)).pb(px(14.)).child(
                        input()
                            .multiline(true)
                            .auto_focus(true)
                            .element_ref(&editor)
                            .submit_behavior(SubmitBehavior::Submit)
                            .placeholder("Ask Alan, or type ! for a command…")
                            .h(px(62.))
                            .font_family(move || draft_font(&draft()))
                            .text_size(move || {
                                px(if draft_font(&draft()) == MONO {
                                    ts::CODE
                                } else {
                                    ts::PROMPT
                                })
                            })
                            .text_color(ink::text)
                            .value(draft)
                            .on_change(move |s: &str| {
                                d.blank_text.update(|m| {
                                    m.insert(id, s.to_owned());
                                })
                            })
                            .on_submit(move |_: &str| submit()),
                    )
                }))
                .child(when(
                    move || !active(),
                    move || {
                        view()
                            .cursor_pointer()
                            .h(px(94.))
                            .p(px(16.))
                            .on_press(move || store.activate(id))
                            .child(
                                body(move || {
                                    if draft().is_empty() {
                                        "Continue draft".into()
                                    } else {
                                        draft()
                                    }
                                })
                                .font_family(move || draft_font(&draft()))
                                .truncate(),
                            )
                    },
                ))
                .child(divider_h())
                .child(
                    row()
                        .h(px(42.))
                        .pl(px(14.)).pr(px(7.))
                        .gap(px(18.))
                        .child(
                            row()
                                .min_w(px(0.))
                                .cursor_pointer()
                                .on_press(move || store.pick_project_for(ProjectAction::Draft(id)))
                                .child(glyph("M2 19V5h7l2 2h11v12z"))
                                .child(
                                    body(move || match env() {
                                        Environment::Home => "Add project".into(),
                                        Environment::Project(k) => format!(
                                            "{} · RW",
                                            label(store, &Environment::Project(k))
                                        ),
                                        e => label(store, &e),
                                    })
                                    .text_size(px(ts::PATH)).truncate(),
                                ),
                        )
                        .child(
                            row().gap(px(6.))
                                .child(glyph("M9 14l6-6M10 6l2-2a5 5 0 0 1 7 7l-3 3M14 18l-2 2a5 5 0 0 1-7-7l3-3"))
                                .cursor_pointer()
                                .on_press(move || store.open_settings_tab(SettingsTab::Routing))
                                .child(
                                    body(move || {
                                        format!(
                                            "{}  ⌄",
                                            profile().unwrap_or_else(|| "No model".into())
                                        )
                                    })
                                    .text_size(px(ts::PATH)).truncate(),
                                ),
                        )
                        .child(view().flex_1())
                        .child(
                            button_sized_view(
                                move || {
                                    if connect() {
                                        "Connect  ↑"
                                    } else if draft().trim_start().starts_with('!') {
                                        "Run  ↑"
                                    } else {
                                        "Send  ↑"
                                    }
                                },
                                Tone::Primary,
                                BtnSize::Sm,
                            )
                            .h(px(29.)).px(px(16.))
                            .on_press(move || {
                                if active() {
                                    submit()
                                } else {
                                    store.activate(id)
                                }
                            }),
                        ),
                ),
        )
        .child(view().h(px(20.)))
        .child(starter(
            "M5 2h9l5 5v15H5zM14 2v6h5M9 12h6m-6 4h6",
            "Try a sample task",
            "Explore a project ↗",
            "Explain how this project works and cite the files you read.",
        ))
        .child(divider_h())
        .child(starter(
            "M4 5l7 7-7 7m9-1h7",
            "Run a command",
            "No model needed ↗",
            "!pwd",
        ))
        .child(divider_h())
        .child(
            row()
                .h(px(42.))
                .px(px(4.))
                .cursor_pointer()
                .gap(px(14.))
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || {
                    store.request_confirm(
                        "Use Alan from another agent",
                        "Use alan mcp-serve as a stdio server in Codex or Antigravity. Review its working directory in your client. Alan does not edit your settings.",
                        "Copy server command",
                        move || drop(set_clipboard_text("alan mcp-serve".to_string())),
                    );
                })
                .child(glyph(
                    "M9 14l6-6M10 6l2-2a5 5 0 0 1 7 7l-3 3M14 18l-2 2a5 5 0 1 1-7-7l3-3",
                ))
                .child(body("Connect another agent").text_size(px(14.)).letter_spacing(px(-0.08)))
                .child(view().flex_1())
                .child(small("Codex or Antigravity ↗").text_size(px(13.))),
        )
        .child(divider_h());
    row()
        .flex_1()
        .justify_center()
        .px(px(24.))
        .gap(move || {
            px(if wide() {
                (width() * 0.06).clamp(38., 100.)
            } else {
                0.
            })
        })
        .child(when(wide, move || {
            rabbit()
                .w(move || px(plate_width()))
                .h(move || px(plate_width() * 1.248))
        }))
        .child(
            column()
                .flex_1()
                .max_w(move || {
                    px(if wide() {
                        (width() * 0.5).min(606.)
                    } else {
                        550.
                    })
                })
                .mt(px(6.))
                .gap(px(22.))
                .justify_center()
                .child(when(
                    move || !wide(),
                    || {
                        row()
                            .justify_center()
                            .child(rabbit().w(px(125.)).h(px(153.)))
                    },
                ))
                .child(intro),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_changes_and_cancelled_setup_never_submit_the_first_task() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.new_view();
            let d = store.desktop;
            let id = d.board.get().active.expect("first draft");
            d.blank_text.update(|m| {
                m.insert(id, "!pwd".into());
            });
            store.open_tile(Target::Settings, false);
            let settings = d.board.get().active.expect("connection settings");
            store.dismiss(settings, true);
            assert_eq!(d.board.get().active, Some(id));
            store.set_draft_project(id, "project".into(), "/project".into());
            assert_eq!(store.focus_view()["environment"]["project_key"], "project");
            assert_eq!(d.blank_text.get()[&id], "!pwd");
            assert!(store.instances.get().is_empty() && store.waking_projects.get().is_empty());
            store.recover_blank("retry".into());
            let restored = d.board.get().active.expect("recovered draft");
            assert_ne!(restored, id);
            assert_eq!(d.blank_text.get()[&restored], "retry");
            assert_eq!(d.blank_text.get()[&id], "!pwd");
        });
    }

    #[test]
    fn choosing_an_open_project_binds_the_existing_root_without_sending() {
        use crate::agent_bridge::tests::mock_live_instance;
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.new_view();
            let d = store.desktop;
            let id = d.board.get().active.unwrap();
            d.blank_text.update(|m| {
                m.insert(id, "!pwd".into());
            });
            let a = mock_live_instance("a", "/agent/7", "/agent/1");
            let dir = a.project_dir.clone().unwrap();
            store.instances.set(vec![a.clone()]);
            store.set_draft_project(id, "project".into(), dir.clone());
            assert_eq!(store.focus_view()["environment"]["boot_id"], "a");
            let mut b = mock_live_instance("b", "/agent/8", "/agent/2");
            b.project_dir = Some(dir.clone());
            store.instances.set(vec![a, b]);
            store.set_draft_project(id, "project".into(), dir);
            assert!(store.palette_open.get());
            let choices = crate::palette::items(store);
            assert_eq!(choices.len(), 2);
            crate::palette::run(store, &choices[1].command);
            assert_eq!(store.focus_view()["environment"]["boot_id"], "b");
            assert_eq!(d.board.get().active, Some(id));
            assert_eq!(d.blank_text.get()[&id], "!pwd");
            assert!(store.waking_projects.get().is_empty());
        });
    }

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
