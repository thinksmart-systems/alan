//! A blank view carries a reference only. Drafts belong to the tile until the
//! user explicitly chooses an operation. Neither a PID nor grants are copied.
use super::scope::{HostScope, NamespaceScope};
use super::{Id, Store, Target, instance, layout::Environment};
use crate::{
    components::*,
    host_runner::LaunchMode,
    state::{Link, ProjectAction},
    workstation::WorkstationPlacement,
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
        Environment::Project(k, Some(WorkstationPlacement::LocalVm)) => {
            json!({"project_key":k,"placement":"local_vm"})
        }
        Environment::Project(k, _) => json!({"project_key":k}),
        Environment::Home(Some(WorkstationPlacement::LocalVm)) => {
            json!({"placement":"local_vm"})
        }
        Environment::Home(_) => Value::Null,
    };
    json!({"kind":"blank","tile_id":id,"environment":environment})
}

pub(super) fn label(store: Store, env: &Environment) -> String {
    match env {
        Environment::Home(_) => "Alan".into(),
        Environment::Boot(k) => instance(store, k)
            .map(|i| i.label())
            .unwrap_or_else(|| "Offline".into()),
        Environment::Project(k, _) => store.projects.with(|list| {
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

    fn scope_placement(&self) -> Option<WorkstationPlacement> {
        match self.desktop.scope.get_untracked() {
            NamespaceScope::Host(h) | NamespaceScope::Domain { host: h, .. } => match h {
                HostScope::LocalNative => Some(WorkstationPlacement::LocalHostNative),
                HostScope::LocalVm => Some(WorkstationPlacement::LocalVm),
                HostScope::RemotePeer { .. } => None,
            },
            NamespaceScope::All => None,
        }
    }

    pub(crate) fn new_unbound_view(&self) {
        let pin = self.scope_placement();
        self.open_tile(Target::Blank(Environment::Home(pin)), true);
    }

    pub(super) fn new_environment(&self) -> Result<Environment, String> {
        super::scope::new_environment_for_scope(*self, &self.desktop.scope.get_untracked())
    }

    pub(crate) fn new_view(&self) {
        match self.new_environment() {
            Ok(env) => self.open_tile(Target::Blank(env), true),
            Err(msg) => self.toast.set(Some((msg, false))),
        }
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
            let id = b.open(Target::Blank(Environment::Home(None)), true);
            d.blank_text.update(|m| {
                m.insert(id, body);
            });
        });
        self.activate_selected(true);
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
            let (title, label) = match action {
                ProjectAction::Draft(_) => ("Choose a project for this draft", "Review"),
                ProjectAction::Select => ("Open project in Alan", "Select"),
                ProjectAction::NewInstance => ("Start an independent Alan instance", "Start"),
            };
            if let Ok(Some(dir)) = file_dialog()
                .title(title)
                .button_label(label)
                .open_folder()
                .await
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

    fn retained_draft_placement(&self, id: Id) -> Option<WorkstationPlacement> {
        let current_env = self.desktop.board.with_untracked(|b| {
            b.tile(id).and_then(|t| match &t.target {
                Target::Blank(env) => Some(env.clone()),
                _ => None,
            })
        });
        current_env
            .as_ref()
            .and_then(|env| self.draft_placement(env))
            .or_else(|| self.scope_placement())
    }

    pub(crate) fn set_draft_project(&self, id: Id, key: String) {
        let pin = self.retained_draft_placement(id);
        self.set_draft_env(id, Environment::Project(key, pin));
    }

    pub(crate) fn set_draft_home(&self, id: Id) {
        let pin = self.retained_draft_placement(id);
        self.set_draft_env(id, Environment::Home(pin));
    }

    fn set_draft_env(&self, id: Id, env: Environment) {
        let target = Target::Blank(env);
        let mut changed = false;
        self.desktop.board.update(|b| {
            if let Some(tile) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id && !t.starting && matches!(t.target, Target::Blank(_)))
            {
                tile.target = target.clone();
                changed = true;
            }
        });
        if changed {
            self.ensure_target_in_scope(&target);
            self.desktop.reveal.update(|n| *n += 1);
        }
    }

    fn take_draft_mounts(&self) -> Vec<crate::model::MountChip> {
        let mounts = self.mount_chips.get_untracked();
        if !mounts.is_empty() {
            self.mount_chips.set(Vec::new());
        }
        mounts
    }
    pub(super) fn draft_placement(&self, env: &Environment) -> Option<WorkstationPlacement> {
        match env {
            Environment::Home(pin) | Environment::Project(_, pin) => *pin,
            Environment::Boot(key) => {
                let is_vm = self.workstation.with_untracked(|w| w.owns_boot(key));
                Some(if is_vm {
                    WorkstationPlacement::LocalVm
                } else {
                    WorkstationPlacement::LocalHostNative
                })
            }
        }
    }

    pub(super) fn ask_from_view(&self, id: Id) -> Result<(), String> {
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
        let scope = crate::canvas::draft_scope_key(id);
        let raw_body = d
            .blank_text
            .with_untracked(|m| m.get(&id).cloned())
            .unwrap_or_default();
        let body = self
            .composer_chips
            .with_untracked(|c| c.reviewed_payload(*self, &scope, &raw_body))?;
        if body.trim().is_empty() {
            return Err("Enter a question or command".into());
        }
        crate::model::parse_submission_intent(&body)?;
        let placement_override = self.draft_placement(&env);
        let project = match env {
            Environment::Home(_) => None,
            Environment::Project(k, _) => Some(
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
        // A submitted draft owns the layout even if the first census arrives after binding.
        d.first_census.replace(false);
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                t.starting = true
            }
        });
        let mut sent = String::new();
        self.composer_chips.update(|c| {
            sent = c.take_payload(&scope, &raw_body);
        });
        self.prompt_history.with(|h| h.record(&scope, &sent));
        d.blank_text.update(|m| {
            m.insert(id, sent);
        });
        let mounts = self.take_draft_mounts();
        self.spawn_project_host_with_placement(
            dir,
            mode,
            self.default_posture.get_untracked(),
            mounts,
            Some((id, temporary)),
            None,
            placement_override,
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
        let mut bound_target = None;
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id && t.starting) {
                t.starting = false;
                if let Some(k) = boot {
                    let path = agent_path.unwrap_or("/agent/root");
                    let target = Target::Agent(k.into(), path.into());
                    t.launch_preview = d.blank_text.with_untracked(|m| m.get(&id).cloned());
                    t.target = target.clone();
                    active = b.active == Some(id) && !b.overview;
                    bound_target = Some(target);
                }
            }
        });
        let bound_target = bound_target?;
        let draft_scope = crate::canvas::draft_scope_key(id);
        let agent_scope = crate::canvas::target_scope_key(&bound_target);
        if self
            .composer_chips
            .with_untracked(|c| c.has_scope(&draft_scope))
        {
            self.composer_chips.update(|c| c.remove_scope(&draft_scope));
        }
        self.prompt_history
            .with(|h| h.migrate_scope(&draft_scope, &agent_scope));
        let mut body = None;
        d.blank_text.update(|m| body = m.remove(&id));
        body.map(|text| (text, active))
    }
}

pub(super) fn rabbit() -> View {
    crate::mascot::hero(crate::mascot::HeroSurface::Paper)
}

pub(crate) fn empty_conversation() -> View {
    column()
        .pt(px(82.))
        .items_center()
        .gap(px(12.))
        .child(rabbit().w(px(116.)).h(px(116.)))
        .child(
            text("What are we working on?")
                .text_color(ink::text)
                .text_size(px(ts::DISPLAY))
                .font_weight(FontWeight(590))
                .letter_spacing(px(-0.7)),
        )
        .child(small("Ask Alan, or type ! for a command."))
}

fn draft_project_selector(
    store: Store,
    id: Id,
    starting: bool,
    env: impl Fn() -> Environment + Copy + 'static,
) -> View {
    let anchor = element_ref();
    let opened = signal(false);
    let close = move || opened.set(false);
    let trigger = row()
        .element_ref(&anchor)
        .min_w(px(0.))
        .h(px(28.))
        .rounded(px(R_SM))
        .px(px(7.))
        .gap(px(6.))
        .hover(|s| s.bg(ink::hover()))
        .cursor_pointer()
        .tooltip(super::hint(move || match env() {
            Environment::Home(Some(crate::workstation::WorkstationPlacement::LocalVm)) => {
                "Temporary workspace · Local VM · click to choose project".into()
            }
            Environment::Home(_) => "Temporary workspace · click to choose project".into(),
            e
            @ Environment::Project(_, Some(crate::workstation::WorkstationPlacement::LocalVm)) => {
                format!("{} · Local VM · Project access (RW)", label(store, &e))
            }
            e => format!("{} · Project access (RW)", label(store, &e)),
        }))
        .on_press(move || {
            if !starting {
                opened.update(|o| *o = !*o);
            }
        })
        .child(symbol_sized(
            include_str!("../../assets/iconmcp/folder.path"),
            14.,
            ink::muted,
        ))
        .child(
            body(move || match env() {
                Environment::Home(_) => "Temporary".into(),
                e => label(store, &e),
            })
            .min_w(px(0.))
            .truncate(),
        )
        .child(when(
            move || !matches!(env(), Environment::Home(_)),
            || caption("RW").text_color(ink::wait),
        ))
        .child(dropdown_chevron(true));

    view().min_w(px(0.)).child(trigger).child(when(
        move || opened.get(),
        move || {
            let cur_env = env();
            let is_temp = matches!(cur_env, Environment::Home(_));
            let projects = store.projects.get();
            let mut menu = column()
                .w(px(264.))
                .p(px(5.))
                .gap(px(1.))
                .rounded(px(R_MD))
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::card)
                .shadow(floating())
                .child(
                    row()
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(R_SM))
                        .cursor_pointer()
                        .bg(if is_temp {
                            ink::accent_wash
                        } else {
                            ink::clear
                        })
                        .hover(|s| s.bg(ink::hover()))
                        .on_press(move || {
                            store.set_draft_home(id);
                            close();
                        })
                        .child(body("Temporary").flex_1().text_color(if is_temp {
                            ink::accent
                        } else {
                            ink::text
                        }))
                        .child(caption("Ephemeral")),
                );
            if !projects.is_empty() {
                menu = menu.child(hairline().my(px(3.)));
                for p in projects {
                    let pkey = p.project_key.clone();
                    let active_p = matches!(&cur_env, Environment::Project(k, _) if k == &pkey);
                    let name = p.display_name();
                    menu = menu.child(
                        row()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(R_SM))
                            .cursor_pointer()
                            .bg(if active_p {
                                ink::accent_wash
                            } else {
                                ink::clear
                            })
                            .hover(|s| s.bg(ink::hover()))
                            .on_press(move || {
                                store.set_draft_project(id, pkey.clone());
                                close();
                            })
                            .child(symbol_sized(
                                include_str!("../../assets/iconmcp/folder.path"),
                                13.,
                                if active_p { ink::accent } else { ink::muted },
                            ))
                            .child(
                                body(name)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_color(if active_p { ink::accent } else { ink::text }),
                            ),
                    );
                }
            }
            menu = menu.child(hairline().my(px(3.))).child(
                row()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::hover()))
                    .on_press(move || {
                        close();
                        store.pick_project_for(ProjectAction::Draft(id));
                    })
                    .child(symbol_sized(
                        include_str!("../../assets/iconmcp/plus.path"),
                        13.,
                        ink::muted,
                    ))
                    .child(body("Browse local folder…").text_color(ink::muted)),
            );
            nsh_core::element::overlay()
                .anchor(&anchor)
                .placement(nsh_core::overlay::Placement::Top)
                .align(nsh_core::overlay::Align::Start)
                .offset(px(5.))
                .margin(px(8.))
                .on_press_outside(move |_: &Point<Points>| close())
                .on_cancel(close)
                .child(menu)
        },
    ))
}

fn handle_draft_editor_shortcut(store: Store, id: Id, editing: bool, key: &str) -> bool {
    let d = store.desktop;
    if !editing || store.desktop_shortcuts_blocked() || d.menu.get_untracked().is_some() {
        return false;
    }
    if key == "shift+tab" {
        let _ = crate::canvas::cycle_default_posture(store);
        return true;
    }
    let scope = crate::canvas::draft_scope_key(id);
    let cur = d
        .blank_text
        .with_untracked(|m| m.get(&id).cloned())
        .unwrap_or_default();
    let next = if key == "ArrowUp" {
        store.prompt_history.with(|h| h.step_up(&scope, &cur))
    } else if key == "ArrowDown" && store.prompt_history.with(|h| h.is_browsing(&scope)) {
        store.prompt_history.with(|h| h.step_down(&scope))
    } else {
        None
    };
    if let Some(val) = next {
        d.blank_text.update(|m| {
            m.insert(id, val);
        });
        true
    } else {
        false
    }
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
            _ => Environment::Home(None),
        })
    };
    let brief_domain = move || match env() {
        Environment::Project(k, _) => format!("project:{k}"),
        Environment::Boot(k) => store
            .matched_project_for_instance(&k)
            .map(|p| format!("project:{}", p.project_key))
            .unwrap_or_else(|| "default".to_string()),
        Environment::Home(_) => "default".to_string(),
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
            || d.scope_open.get_untracked()
            || store.mount_picker_open.get_untracked()
            || store.open_prompt.with_untracked(Option::is_some)
            || store.palette_open.get_untracked()
            || store.settings_open.get_untracked()
            || d.menu.get_untracked().is_some()
            || !store.composer_in_view(Some(id))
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
    let width = move || (store.scoped_width(id) - 2.).max(0.);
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
                store.activate_at_pointer(id);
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
                            move || rabbit().w(px(96.)).h(px(96.)),
                        ))
                        .child(when(
                            move || height.get() > 400. && height.get() <= 480.,
                            move || rabbit().w(px(76.)).h(px(76.)),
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
                .child(crate::canvas::reading(crate::memory::morning_brief_card(
                    store,
                    brief_domain,
                )))
                .child(crate::canvas::reading({
                    let is_cmd = move || draft().trim_start().starts_with('!');
                    let has_chips = move || {
                        store
                            .composer_chips
                            .with(|c| c.has_any(&crate::canvas::draft_scope_key(id)))
                    };
                    crate::canvas::style_composer_frame(composer_frame(), is_cmd)
                        .on_file_drop(move |ev: &FileDropEvent| {
                            if !starting {
                                crate::canvas::handle_dropped_files(store, &ev.uris);
                            }
                        })
                        .child(crate::canvas::chips_strip(
                            store,
                            move || crate::canvas::draft_scope_key(id),
                            false,
                        ))
                        .child(
                            when(active, move || {
                                let editing = signal(false);
                                on_key_with(
                                    "mod+enter",
                                    KeyOptions {
                                        when: When::Always,
                                        over_focused: OverFocused::Always,
                                        ..Default::default()
                                    },
                                    move |_| submit(),
                                );
                                effect(move || {
                                    if !editing.get() {
                                        return;
                                    }
                                    for key in ["shift+tab", "ArrowUp", "ArrowDown"] {
                                        on_key_with(
                                            key,
                                            KeyOptions {
                                                when: When::Always,
                                                over_focused: OverFocused::Always,
                                                ..Default::default()
                                            },
                                            move |_| {
                                                handle_draft_editor_shortcut(
                                                    store,
                                                    id,
                                                    editing.get_untracked(),
                                                    key,
                                                );
                                            },
                                        );
                                    }
                                });
                                composer_text().child(
                                    row()
                                        .items_start()
                                        .gap(px(6.))
                                        .child(crate::canvas::shell_mode_badge(is_cmd))
                                        .child(
                                            view().flex_1().min_w(px(0.)).child(
                                                input()
                                                    .on_focus(move || editing.set(true))
                                                    .on_blur(move || editing.set(false))
                                                    .multiline(true)
                                                    .placeholder(PROMPT)
                                                    .h(move || {
                                                        d.composer_height(&draft(), Some(id))
                                                    })
                                                    .font_family(move || draft_font(&draft()))
                                                    .text_size(px(ts::READING))
                                                    .text_color(ink::text)
                                                    .caret_color(ink::accent())
                                                    .value(draft)
                                                    .auto_focus(true)
                                                    .element_ref(&editor)
                                                    .submit_behavior(SubmitBehavior::Submit)
                                                    .on_change(move |s: &str| {
                                                        let scope =
                                                            crate::canvas::draft_scope_key(id);
                                                        let prev = d
                                                            .blank_text
                                                            .with_untracked(|m| m.get(&id).cloned())
                                                            .unwrap_or_default();
                                                        let next = crate::canvas::apply_draft_input(
                                                            store, &scope, &prev, s,
                                                        );
                                                        d.blank_text.update(|m| {
                                                            m.insert(id, next);
                                                        })
                                                    })
                                                    .on_submit(move |_: &str| submit()),
                                            ),
                                        ),
                                )
                            })
                            .otherwise(move || {
                                if starting {
                                    row()
                                        .h(px(62.))
                                        .p(px(14.))
                                        .gap(px(8.))
                                        .items_center()
                                        .child(crate::mascot::silhouette(
                                            crate::mascot::MascotMood::RunGear1,
                                            24.,
                                            ink::accent,
                                        ))
                                        .child(small("Starting Alan…"))
                                } else {
                                    composer_text().child(
                                        view()
                                            .h(move || d.composer_height(&draft(), Some(id)))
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
                                .child(draft_project_selector(store, id, starting, env))
                                .child(project_tool(
                                    || "Mount".into(),
                                    crate::platform_chrome::PlatformChrome::current()
                                        .shift_mod_key("M"),
                                    move || {
                                        if !starting {
                                            store.open_mount_picker();
                                        }
                                    },
                                ))
                                .child(view().flex_1())
                                .child(model_tool(store, is_cmd, Some(id)))
                                .child(
                                    crate::canvas::send_control(
                                        move || {
                                            starting || (draft().trim().is_empty() && !has_chips())
                                        },
                                        move || {
                                            let chrome =
                                                crate::platform_chrome::PlatformChrome::current();
                                            if starting {
                                                "Starting Alan…"
                                            } else if connect() {
                                                "Connect a model"
                                            } else if is_cmd() {
                                                chrome.run_command_label()
                                            } else {
                                                chrome.send_label()
                                            }
                                        },
                                    )
                                    .on_press(move || {
                                        if !active() {
                                            store.activate(id)
                                        } else if !draft().trim().is_empty() || has_chips() {
                                            submit()
                                        }
                                    }),
                                ),
                        )
                }))
                .child(crate::canvas::reading(
                    row().h(px(30.)).items_center().child(when(active, move || {
                        crate::canvas::approval_control(store, false)
                    })),
                )),
        )
}

#[cfg(test)]
#[path = "blank_tests.rs"]
mod tests;
