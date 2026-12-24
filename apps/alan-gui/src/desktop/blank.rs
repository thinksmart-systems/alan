//! A blank view carries a reference only. Drafts belong to the tile until the
//! user explicitly chooses an operation. Neither a PID nor grants are copied.
use super::{Id, Store, Target, current, instance, layout::Environment};
use crate::{
    components::*,
    host_runner::LaunchMode,
    state::{Link, ProjectAction},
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
            .map(|i| i.label())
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
                .accounts
                .iter()
                .find(|r| r["is_default"] == true)?["id"]
                .as_str()
                .map(str::to_owned)
        })
    }

    pub(crate) fn new_unbound_view(&self) {
        self.open_tile(Target::Blank(Environment::Home), true);
    }

    pub(super) fn new_environment(&self) -> Environment {
        let source = self
            .desktop
            .board
            .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()))
            .unwrap_or_else(|| current(*self));
        match source {
            Target::Agent(k, agent) => {
                if let Some(project_key) = self.project_key_for_scoped_agent(&k, &agent) {
                    Environment::Project(project_key)
                } else if instance(*self, &k).is_some_and(|i| i.is_scratchpad())
                    || self.is_ephemeral_scoped_agent(&k, &agent)
                {
                    Environment::Home
                } else {
                    Environment::Boot(k)
                }
            }
            Target::Namespace(k) | Target::Diff(k) => {
                let scoped_key = instance(*self, &k)
                    .and_then(|i| self.project_key_for_scoped_agent(&k, &i.agent_path()));
                if let Some(project_key) = scoped_key {
                    Environment::Project(project_key)
                } else if instance(*self, &k).is_some_and(|i| {
                    i.is_scratchpad() || self.is_ephemeral_scoped_agent(&k, &i.agent_path())
                }) {
                    Environment::Home
                } else {
                    Environment::Boot(k)
                }
            }
            Target::Project(k) => Environment::Project(k),
            Target::Blank(e) => e,
            Target::Home | Target::Settings | Target::Welcome | Target::RestoringSlot(_) => {
                Environment::Home
            }
        }
    }

    pub(crate) fn new_view(&self) {
        self.open_tile(Target::Blank(self.new_environment()), true);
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
        if nsh_ui_sdk::is_agent_action_in_progress() {
            tracing::debug!("suppressed native OpenDialog during agent action");
            return;
        }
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
                        "{} will be saved as a project. Sending starts a new conversation with read and write access to this folder. Nothing is sent now.",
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

    pub(crate) fn set_draft_project(&self, id: Id, key: String) {
        self.desktop.board.update(|b| {
            if let Some(tile) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id && !t.starting && matches!(t.target, Target::Blank(_)))
            {
                tile.target = Target::Blank(Environment::Project(key));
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
                    Target::Blank(env)
                        if !tile.starting
                            && !tile.hidden
                            && b.active == Some(id)
                            && !b.overview =>
                    {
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
        let project = match env {
            Environment::Home => None,
            Environment::Project(k) => Some(
                self.projects
                    .with_untracked(|list| {
                        list.iter()
                            .find(|p| p.project_key == k)
                            .map(|p| p.canonical_root_path.clone())
                    })
                    .ok_or("Choose the project again")?,
            ),
            Environment::Boot(key) => {
                let i = instance(*self, &key)
                    .filter(|i| i.link == Link::Live)
                    .ok_or("This environment is offline. Your draft is still here.")?;
                Some(
                    i.project_dir
                        .filter(|_| i.managed)
                        .or_else(|| {
                            self.matched_project_for_instance(&key)
                                .map(|p| p.canonical_root_path)
                        })
                        .ok_or("Choose a project for this conversation")?,
                )
            }
        };
        let temporary = project.is_none();
        let (dir, mode) = if let Some(dir) = project {
            if self.is_starting_project(&dir) {
                return Err("Another chat is starting. Try again shortly.".into());
            }
            (dir, self.default_mode.get_untracked())
        } else {
            let dir = std::env::temp_dir().join(format!(
                "alan-scratch-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_micros()
            ));
            std::fs::create_dir(&dir).map_err(|e| format!("Cannot start chat: {e}"))?;
            (dir, LaunchMode::Ephemeral)
        };
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                t.starting = true
            }
        });
        self.spawn_project_host(
            dir,
            mode,
            self.default_posture.get_untracked(),
            vec![],
            Some((id, temporary)),
            None,
        );
        Ok(())
    }

    // Retain the tile, its position and the user's current focus while the Host starts.
    pub(crate) fn finish_blank(
        &self,
        id: Id,
        boot: Option<&str>,
        agent_path: Option<&str>,
    ) -> Option<(String, bool)> {
        let d = self.desktop;
        let mut active = false;
        let mut bound = false;
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id && t.starting) {
                t.starting = false;
                if let Some(k) = boot {
                    let path = agent_path.unwrap_or("/agent/root");
                    t.target = Target::Agent(k.into(), path.into());
                    active = b.active == Some(id) && !b.overview;
                    bound = true;
                }
            }
        });
        if !bound {
            return None;
        }
        let mut body = None;
        d.blank_text.update(|m| body = m.remove(&id));
        body.map(|text| (text, active))
    }
}

// The website plate is white ink on black. Its luminance is the coverage
// of the same engraving on the desktop's light and dark paper.
fn rabbit_ink() -> Hsla {
    if is_dark() {
        hex(0xc8daff)
    } else {
        ink::accent()
    }
}
pub(super) fn rabbit() -> View {
    engraving(rabbit_ink)
}
pub(super) fn engraving(tint: fn() -> Hsla) -> View {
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
        Some(src) => {
            let src = src.clone();
            view().child(dynamic(move || {
                let color = tint();
                image(src.clone()).w_full().h_full().tint_color(color)
            }))
        }
        None => view(),
    }
}

pub(crate) fn empty_conversation() -> View {
    column()
        .pt(px(82.))
        .items_center()
        .gap(px(12.))
        .child(rabbit().w(px(108.)).h(px(135.)))
        .child(
            text("What are we working on?")
                .text_color(ink::text)
                .text_size(px(ts::DISPLAY))
                .font_weight(FontWeight(590))
                .letter_spacing(px(-0.7)),
        )
        .child(small("Ask Alan, or type ! for a command."))
}

pub(super) fn render(store: Store, id: Id) -> View {
    let d = store.desktop;
    let starting = d
        .board
        .with_untracked(|b| b.tile(id).is_some_and(|t| t.starting));
    let active = move || !starting && d.board.with(|b| b.active == Some(id) && !b.overview);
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
    let brief_domain = move || match env() {
        Environment::Project(k) => format!("project:{k}"),
        Environment::Boot(k) => store
            .matched_project_for_instance(&k)
            .map(|p| format!("project:{}", p.project_key))
            .unwrap_or_else(|| "default".to_string()),
        Environment::Home => "default".to_string(),
    };
    let model_settings = move || store.open_tile(Target::Welcome, false);
    let connect = move || {
        !draft().trim_start().starts_with('!')
            && store.default_profile().is_none()
            && !store.default_pool()
    };
    let submit = move || {
        if !active()
            || store.confirm_quit.get_untracked()
            || store.confirm_action.with_untracked(Option::is_some)
            || d.delegation.get_untracked()
            || d.agents_monitor.get_untracked()
            || store.mount_picker_open.get_untracked()
            || store.open_prompt.with_untracked(Option::is_some)
            || store.palette_open.get_untracked()
            || store.settings_open.get_untracked()
            || d.menu.get_untracked().is_some()
        {
            return;
        }
        if connect() {
            model_settings();
        } else {
            let domain = brief_domain();
            if store.has_due_memory_brief(&domain) {
                store.dismiss_memory_brief(domain);
            }
            if let Err(message) = store.ask_from_view(id) {
                store.toast.set(Some((message, false)));
            }
        }
    };
    let width = move || d.board.with(|b| b.tile(id).map_or(0., |t| b.width(t) - 2.));
    let height = signal(640f32);
    let title_size = move || (width() * 0.035).clamp(23., ts::HERO);
    const PROMPT: &str = "Describe a task, or type ! for a command…";
    let editor = element_ref();
    let history_boot = move || match env() {
        Environment::Boot(key)
            if store
                .instances
                .with(|list| list.iter().any(|i| i.key() == key && i.link == Link::Live)) =>
        {
            Some(key)
        }
        _ => None,
    };
    let command = move || {
        if !active() {
            store.activate(id);
        }
        if draft().is_empty() {
            d.blank_text.update(|m| {
                m.insert(id, "!".to_owned());
            });
        } else if !draft().trim_start().starts_with('!') {
            store.toast.set(Some((
                "Start a command with !. Your draft is unchanged.".into(),
                false,
            )));
        }
        editor.focus();
    };
    let starter = move |icon: &'static str, name: &'static str, detail: &'static str| {
        row()
            .h(px(36.))
            .rounded(px(R_SM))
            .px(px(4.))
            .cursor_pointer()
            .gap(px(12.))
            .hover(|s| s.bg(ink::select()))
            .child(symbol(icon, ink::accent))
            .child(
                body(name)
                    .text_size(px(14.))
                    .font_weight(FontWeight(470))
                    .letter_spacing(px(-0.12)),
            )
            .child(view().flex_1())
            .child(when(
                move || width() >= 432.,
                move || small(detail).text_size(px(12.)).truncate(),
            ))
            .child(symbol(
                include_str!("../../assets/iconmcp/arrow-up-right.path"),
                ink::accent,
            ))
    };
    let actions = column()
        .w_full()
        .max_w(move || px((width() - 55.).min(452.)))
        .gap(px(0.))
        .child(when(
            move || history_boot().is_none(),
            move || {
                starter(
                    include_str!("../../assets/iconmcp/folder.path"),
                    "Choose a project",
                    "Work in a local folder",
                )
                .on_press(move || store.pick_project_for(ProjectAction::Draft(id)))
            },
        ))
        .child(when(
            move || history_boot().is_some(),
            move || {
                starter(
                    include_str!("../../assets/iconmcp/history.path"),
                    "Session history",
                    "Continue saved work",
                )
                .on_press(move || {
                    if let Some(key) = history_boot() {
                        store.browse(key, super::HISTORY.into());
                    }
                })
            },
        ))
        .child(divider_h())
        .child(
            starter(
                include_str!("../../assets/iconmcp/terminal.path"),
                "Run a command",
                "No model needed",
            )
            .on_press(command),
        )
        .child(divider_h())
        .child(
            starter(
                include_str!("../../assets/iconmcp/link.path"),
                "Connect an agent",
                "Codex or Antigravity",
            )
            .tooltip(super::hint("Use Alan from Codex or Antigravity.\nClick to review the MCP setup command."))
            .on_press(move || {
                store.request_confirm(
                    "Use Alan from another agent",
                    "Use alan mcp-serve as a stdio server in Codex or Antigravity. Review its working directory in your client. Alan does not edit your settings.",
                    "Copy server command",
                    move || drop(set_clipboard_text("alan mcp-serve".to_string())),
                );
            }));
    column()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .on_press(move || {
            if !d.board.with_untracked(|b| b.active == Some(id)) {
                store.activate(id);
            }
        })
        .on_layout(move |bounds: &Bounds<Points>| {
            let h = bounds.size.height.0;
            if h > 0. && (height.get_untracked() - h).abs() > 0.5 {
                height.set(h);
            }
        })
        .child(if starting {
            column()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(crate::canvas::reading(
                    column()
                        .p(px(18.))
                        .child(small("You").font_weight(FontWeight::SEMIBOLD))
                        .child(body(draft()).font_family(draft_font(&draft()))),
                ))
        } else {
            column()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .gap(px(0.))
                .child(view().flex_1().min_h(px(8.)))
                .child(
                    column()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(0.))
                        .child(when(
                            move || height.get() > 480.,
                            move || rabbit().w(px(84.)).h(px(105.)),
                        ))
                        .child(when(
                            move || height.get() > 400. && height.get() <= 480.,
                            move || rabbit().w(px(64.)).h(px(80.)),
                        ))
                        .child(
                            view()
                                .mt(px(12.))
                                .mb(move || px((height.get() * 0.024).min(22.)))
                                .px(px(14.))
                                .child(
                                    text("What are we working on?")
                                        .font_weight(FontWeight(590))
                                        .text_color(ink::text)
                                        .text_size(move || px(title_size()))
                                        .line_height(move || px(title_size() * 1.14))
                                        .letter_spacing(move || px(-0.035 * title_size())),
                                ),
                        )
                        .child(actions),
                )
                .child(view().flex_1().min_h(px(12.)))
        })
        .child(
            column()
                .flex_shrink_0()
                .gap(px(0.))
                .child(crate::canvas::reading(
                    crate::settings::memory::morning_brief_card(store, brief_domain),
                ))
                .child(crate::canvas::reading(
                    composer_frame()
                        .child(
                            when(active, move || {
                                on_key_with(
                                    "mod+enter",
                                    KeyOptions {
                                        when: When::Always,
                                        over_focused: OverFocused::Always,
                                        ..Default::default()
                                    },
                                    move |_| submit(),
                                );
                                composer_text().child(
                                    input()
                                        .multiline(true)
                                        .placeholder(PROMPT)
                                        .h(move || d.composer_height(&draft()))
                                        .font_family(move || draft_font(&draft()))
                                        .text_size(px(ts::READING))
                                        .text_color(ink::text)
                                        .value(draft)
                                        .auto_focus(true)
                                        .element_ref(&editor)
                                        .submit_behavior(SubmitBehavior::Submit)
                                        .on_change(move |s: &str| {
                                            d.blank_text.update(|m| {
                                                m.insert(id, s.to_owned());
                                            })
                                        })
                                        .on_submit(move |_: &str| submit()),
                                )
                            })
                            .otherwise(move || {
                                if starting {
                                    view().h(px(62.)).p(px(14.)).child(small("Starting Alan…"))
                                } else {
                                    composer_text().child(
                                        view()
                                            .h(move || d.composer_height(&draft()))
                                            .overflow_hidden()
                                            .on_press(move || store.activate(id))
                                            .child(
                                                text(move || {
                                                    let value = draft();
                                                    if value.is_empty() {
                                                        PROMPT.to_string()
                                                    } else {
                                                        value
                                                    }
                                                })
                                                .font_family(move || draft_font(&draft()))
                                                .text_size(px(ts::READING))
                                                .text_color(move || {
                                                    if draft().is_empty() {
                                                        ink::muted()
                                                    } else {
                                                        ink::text()
                                                    }
                                                }),
                                            ),
                                    )
                                }
                            }),
                        )
                        .child(
                            composer_tools()
                                .child(project_tool(
                                    move || match env() {
                                        Environment::Home => "Temporary".into(),
                                        e => label(store, &e),
                                    },
                                    "Choose a project",
                                    move || {
                                        if !starting {
                                            store.pick_project_for(ProjectAction::Draft(id))
                                        }
                                    },
                                ))
                                .child(when(
                                    move || env() != Environment::Home,
                                    || {
                                        view()
                                            .flex_shrink_0()
                                            .tooltip(super::hint("Project access · read and write"))
                                            .child(small("RW").text_color(ink::wait))
                                    },
                                ))
                                .child(view().flex_1())
                                .child(model_tool(
                                    store,
                                    move || draft().trim_start().starts_with('!'),
                                    Some(id),
                                ))
                                .child(
                                    crate::canvas::send_control(
                                        move || starting || draft().trim().is_empty(),
                                        move || {
                                            let chrome =
                                                crate::platform_chrome::PlatformChrome::current();
                                            if starting {
                                                "Starting Alan…"
                                            } else if connect() {
                                                "Connect a model"
                                            } else if draft().trim_start().starts_with('!') {
                                                chrome.run_command_label()
                                            } else {
                                                chrome.send_label()
                                            }
                                        },
                                    )
                                    .on_press(move || {
                                        if !active() {
                                            store.activate(id)
                                        } else if !draft().trim().is_empty() {
                                            submit()
                                        }
                                    }),
                                ),
                        ),
                ))
                .child(crate::canvas::reading(
                    row()
                        .h(px(34.))
                        .pb(px(6.))
                        .items_center()
                        .child(when(active, move || {
                            crate::canvas::approval_control(store, false)
                        })),
                )),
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
            assert_eq!(
                store.ask_from_view(id),
                Err("Select this view before sending".into())
            );
            assert_eq!(d.board.get().active, Some(settings));
            store.activate(id);
            assert_eq!(d.blank_text.get()[&id], "!pwd");
            store.activate(settings);
            store.dismiss(settings, true);
            assert_eq!(d.board.get().active, Some(id));
            store.set_draft_project(id, "project".into());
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
    fn choosing_an_open_project_preselects_its_scope_without_sending() {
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
            let mut b = mock_live_instance("b", "/agent/8", "/agent/2");
            b.project_dir = Some(dir);
            store.instances.set(vec![a, b]);
            store.set_draft_project(id, "project".into());
            assert!(!store.palette_open.get());
            assert_eq!(store.focus_view()["environment"]["project_key"], "project");
            assert_eq!(d.board.get().active, Some(id));
            assert_eq!(d.blank_text.get()[&id], "!pwd");
            assert!(store.waking_projects.get().is_empty());
        });
    }

    #[test]
    fn new_chat_keeps_its_tile_and_finishing_in_the_background_does_not_take_focus() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let d = store.desktop;
            d.board.update(|b| {
                b.open(Target::Agent("old".into(), "/agent/8".into()), false);
            });
            store.new_view();
            let id = d.board.get().active.unwrap();
            assert_eq!(store.focus_view()["environment"]["boot_id"], "old");
            d.blank_text.update(|m| {
                m.insert(id, "!ls".into());
            });
            d.board.update(|b| b.tiles[1].starting = true);
            assert!(store.ask_from_view(id).is_err());
            assert_eq!(store.finish_blank(id, None, None), None);
            assert_eq!(d.blank_text.get()[&id], "!ls");
            let pool = crate::submissions::Selection {
                target: "pools/review".into(),
                effort: None,
            };
            d.set_tile_model(id, Some(pool.clone()));
            d.board.update(|b| b.tiles[1].starting = true);
            store.new_unbound_view();
            let fresh = store.focus_view();
            assert!(fresh["environment"].is_null());
            assert_eq!(
                store.finish_blank(id, Some("new"), Some("/agent/17")),
                Some(("!ls".into(), false))
            );
            assert_eq!(store.finish_blank(id, Some("new"), None), None);
            assert_eq!(d.chat_model("new", "/agent/17"), Some(pool));
            assert_eq!(d.tile_model(None), None);
            assert_eq!(store.focus_view(), fresh);
            let board = d.board.get();
            assert_eq!(board.tiles.len(), 3);
            assert_eq!(board.tiles[0].target.boot(), Some("old"));
            assert_eq!(board.tiles[1].id, id);
            assert_eq!(board.tiles[1].target.boot(), Some("new"));
            assert!(d.blank_text.get().is_empty());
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

    #[test]
    fn pick_project_is_suppressed_during_agent_action() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            assert!(!nsh_ui_sdk::is_agent_action_in_progress());
            store.new_view();
            let id = store.desktop.board.get().active.expect("blank tile");
            nsh_ui_sdk::with_agent_action_guard(|| {
                assert!(nsh_ui_sdk::is_agent_action_in_progress());
                store.pick_project();
                store.pick_project_for(ProjectAction::NewInstance);
                store.pick_project_for(ProjectAction::Draft(id));
            });
            assert!(!nsh_ui_sdk::is_agent_action_in_progress());
            assert!(store.confirm_action.get().is_none());
            assert!(store.selected_project.get().is_none());
            assert!(store.projects.get().is_empty());
            assert!(store.waking_projects.get().is_empty());
            assert!(store.toast.get().is_none());
        });
    }

    #[test]
    fn new_view_from_scoped_project_stays_pinned_after_switching_agents() {
        use crate::agent_bridge::tests::mock_live_instance;
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let proj_a = crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-a".into(),
                canonical_root_path: std::path::PathBuf::from("/tmp/alpha"),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: Vec::new(),
            };
            let proj_b = crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-b".into(),
                canonical_root_path: std::path::PathBuf::from("/tmp/beta"),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: Vec::new(),
            };
            store.projects.set(vec![proj_a, proj_b]);
            let inst = mock_live_instance("canonical", "/agent/1", "/agent/2");
            store.instances.set(vec![inst]);
            store.scoped_workstreams.with(|list| {
                list.push((
                    "canonical".into(),
                    "/agent/2".into(),
                    std::path::PathBuf::from("/tmp/alpha"),
                    "governed".into(),
                ));
                list.push((
                    "canonical".into(),
                    "/agent/3".into(),
                    std::path::PathBuf::from("/tmp/beta"),
                    "governed".into(),
                ));
            });
            store.open_tile(Target::Agent("canonical".into(), "/agent/2".into()), true);
            store.new_view();
            let blank_id = store.desktop.board.get().active.expect("blank tile");
            assert_eq!(
                store.focus_view()["environment"],
                json!({"project_key": "proj-a"})
            );
            // Switch the canonical instance to Project B and confirm the blank
            // view created from Project A stays pinned to Project A.
            store.focus_agent("canonical", "/agent/3".into());
            store.activate(blank_id);
            assert_eq!(
                store.focus_view()["environment"],
                json!({"project_key": "proj-a"})
            );
            // Unbound ephemeral scoped Agents preserve Home identity on Command-N.
            store
                .ephemeral_scoped_agents
                .with(|list| list.push(("canonical".into(), "/agent/4".into())));
            store.open_tile(Target::Agent("canonical".into(), "/agent/4".into()), true);
            store.new_view();
            assert_eq!(store.focus_view()["environment"], Value::Null);
            // Project-backed ephemeral Agents still preserve their project binding.
            store
                .ephemeral_scoped_agents
                .with(|list| list.push(("canonical".into(), "/agent/2".into())));
            store.open_tile(Target::Agent("canonical".into(), "/agent/2".into()), true);
            store.new_view();
            assert_eq!(
                store.focus_view()["environment"],
                json!({"project_key": "proj-a"})
            );
        });
    }
}
