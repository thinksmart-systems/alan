use super::*;

pub(super) fn slash_commands() -> Vec<CompletionCandidate> {
    let routing = [
        ("routing", "manage provider accounts, roles, and pools"),
        ("accounts", "view routing accounts"),
        ("roles", "manage routing role bindings"),
        ("quota", "view and refresh account quotas"),
    ]
    .map(|(name, detail)| CompletionCandidate::new(name, Some(detail.into())));
    super::project::default_commands()
        .into_iter()
        .chain(routing)
        .collect()
}

impl FileBackedApp {
    pub(in crate::file_backed) fn handle_command(
        &mut self,
        text: &str,
    ) -> Option<FileBackedAction> {
        let command = text.strip_prefix('/')?;
        let name = command.split_whitespace().next().unwrap_or("");
        match name {
            "login" => self.login_command(command.strip_prefix("login").unwrap_or("")),
            "settings" => self.settings_command(command.strip_prefix("settings").unwrap_or("")),
            "routing" | "roles" | "accounts" | "quota" => {
                self.routing_command(name);
                None
            }
            "status" => self.model_status_command(),
            "doctor" => self.doctor_command(),
            "issue" => self.issue_command(command.strip_prefix("issue").unwrap_or("")),
            "bug" => self.issue_command(command.strip_prefix("bug").unwrap_or("")),
            "model" => self.model_command(command.strip_prefix("model").unwrap_or("").trim()),
            "resume" => self.resume_command(command.strip_prefix("resume").unwrap_or("")),
            "fork" => self.fork_command(command.strip_prefix("fork").unwrap_or("")),
            "permissions" => {
                self.permissions_command(command.strip_prefix("permissions").unwrap_or(""))
            }
            "summary" => self.summary_command(command.strip_prefix("summary").unwrap_or("")),
            "streams" => self.streams_command(command.strip_prefix("streams").unwrap_or("")),
            "focus" => self.focus_command(command.strip_prefix("focus").unwrap_or("")),
            "root" => self.root_command(command.strip_prefix("root").unwrap_or("")),
            "new" => self.new_session_command(),
            "tape" if command.trim() == "tape" => {
                self.modal.active = true;
                self.modal
                    .reset_for_mode(action_modal::ModalMode::Tape, false);
                self.modal.owner_path = self.agent_path.clone();
                self.modal.rows = super::super::tape_view::build_tape_lines_from_app(self);
                Some(FileBackedAction::ReadTape)
            }
            "man" => {
                let topic = command.strip_prefix("man").unwrap_or("").trim().to_string();
                let (owner, content) = super::super::man_view::fallback_content(&topic);
                self.modal.active = true;
                self.modal
                    .reset_for_mode(action_modal::ModalMode::Man, false);
                self.modal.owner_path = owner;
                self.modal.rows = super::super::man_view::format_man_lines(&content, self.theme);
                Some(FileBackedAction::ReadMan {
                    topic,
                    generation: self.modal.generation,
                })
            }
            "project" if command.trim() == "project" => {
                if let Some((_, retained)) = self.uncertain_project_mount.as_ref() {
                    if self.project_recovery_boundary_available(false) {
                        return Some(FileBackedAction::Project(retained.clone()));
                    }
                    self.notice = Some(Notice::warning(
                        "project outcome unknown; wait, then /project retries the same selection",
                    ));
                    return None;
                }
                if !self.project_boundary_available(false) {
                    self.notice =
                        Some("wait for the current Agent turn before selecting a project".into());
                } else if self.project.is_some() {
                    self.notice = Some("revoke the active project before selecting another".into());
                } else {
                    self.project_selection = Some(ProjectAccess::ReadWrite);
                    self.input_intent = InputIntent::Command;
                    self.composer.set_text(
                        self.project_candidate
                            .as_ref()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                    self.notice = Some(
                        format!(
                            "project path · {} · Enter approve · Tab toggle · Esc cancel",
                            ProjectAccess::ReadWrite.label()
                        )
                        .into(),
                    );
                }
                None
            }
            "project" if command.trim() == "project revoke" => {
                if !self.project_recovery_boundary_available(false) {
                    self.notice =
                        Some("wait for the current Agent turn before revoking a project".into());
                    None
                } else if self.project_cleanup.is_some() && self.pending_project_control.is_none() {
                    self.project_cleanup_attempted = false;
                    self.notice = Some("explicit candidate cleanup retry requested".into());
                    None
                } else if let Some(grant_id) = self.retained_project_grant() {
                    Some(FileBackedAction::Project(ProjectControl::Revoke {
                        grant_id,
                    }))
                } else {
                    Some(FileBackedAction::RevokeCurrentProject)
                }
            }
            "project" => {
                self.notice = Some("usage: /project or /project revoke".into());
                None
            }
            "leases" => self.leases_command(command.strip_prefix("leases").unwrap_or("")),
            "quit" => {
                self.should_quit = true;
                Some(FileBackedAction::Quit)
            }
            "compact" => Some(FileBackedAction::MachineCtl {
                command: "compact".to_string(),
                success_notice: "compact requested".to_string(),
            }),
            "rollback" => Some(FileBackedAction::MachineCtl {
                command: "rollback".to_string(),
                success_notice: "rollback requested".to_string(),
            }),
            "continue" | "discard" if command.trim() == name => {
                self.auto_continue_on_empty_cancel = false;
                Some(FileBackedAction::MachineCtl {
                    command: format!("queue-v1 {name}"),
                    success_notice: format!("queue {name} requested"),
                })
            }
            "clear" => {
                self.clear_local_receipts();
                self.transcript.clear();
                self.turn_prompts.clear();
                self.action_cells.clear();
                self.pending_remote_turn_start = None;
                self.clear_late_thinking_latch();
                self.scrollback_front_is_partial = false;
                if self.confirmation.is_none() {
                    self.staged_confirmation_outcome = None;
                }
                None
            }
            "help" => {
                self.notice = Some(super::super::help::help_text().into());
                None
            }
            _ => {
                self.notice = Some(Notice::warning(format!("unknown command: /{name}")));
                None
            }
        }
    }

    pub(in crate::file_backed) fn leases_command(
        &mut self,
        argument: &str,
    ) -> Option<FileBackedAction> {
        let mut parts = argument.split_whitespace();
        match parts.next() {
            None | Some("list") => {
                self.modal.active = true;
                self.switch_modal_mode(action_modal::ModalMode::Status);
                None
            }
            Some("revoke") => {
                if let Some(grant_id) = parts.next() {
                    if parts.next().is_some()
                        || grant_id.contains('/')
                        || matches!(grant_id, "." | "..")
                    {
                        self.notice = Some(Notice::warning("usage: /leases [revoke <grant_id>]"));
                        return None;
                    }
                    if self.retained_project_grant().as_deref() == Some(grant_id)
                        || self.project_cleanup.as_deref() == Some(grant_id)
                    {
                        self.notice = Some(Notice::warning(format!(
                            "grant `{grant_id}` is the active project mount; use /project revoke"
                        )));
                        return None;
                    }
                    return Some(FileBackedAction::RevokeHostGrant {
                        grant_id: grant_id.to_string(),
                    });
                }
                if self.status_diagnostics.jit_leases.len() == 1 {
                    let grant_id = self.status_diagnostics.jit_leases[0].id.clone();
                    return Some(FileBackedAction::RevokeHostGrant { grant_id });
                }
                self.modal.active = true;
                self.switch_modal_mode(action_modal::ModalMode::Status);
                self.notice = Some(
                    "select a JIT lease with ←/→ and press x to revoke, or run /leases revoke <id>"
                        .into(),
                );
                None
            }
            Some(_) => {
                self.notice = Some(Notice::warning("usage: /leases [revoke <grant_id>]"));
                None
            }
        }
    }

    pub(in crate::file_backed) fn permissions_command(
        &mut self,
        argument: &str,
    ) -> Option<FileBackedAction> {
        let arg = argument.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" => self.toggle_trust_posture(),
            "governed" | "gov" => self.set_trust_posture(presentation::TuiTrustPosture::Governed),
            "smart" | "confined-smart" | "confined/smart" | "confined_smart" => {
                self.set_trust_posture(presentation::TuiTrustPosture::Smart)
            }
            "trust" | "trusted" | "confined" | "confined-trusted" | "confined/trusted"
            | "confined_trusted" | "auto-approve" | "auto_approve" => {
                self.set_trust_posture(presentation::TuiTrustPosture::Trust)
            }
            _ => {
                self.notice = Some(Notice::warning(
                    "usage: /permissions [governed|smart|trust] (or press Shift+Tab to cycle)",
                ));
                None
            }
        }
    }

    pub(in crate::file_backed) fn toggle_trust_posture(&mut self) -> Option<FileBackedAction> {
        let next = match presentation::classify_trust_posture(self.trust_posture_label.as_deref()) {
            presentation::TuiTrustPosture::Governed => presentation::TuiTrustPosture::Smart,
            presentation::TuiTrustPosture::Smart => presentation::TuiTrustPosture::Trust,
            presentation::TuiTrustPosture::Trust => presentation::TuiTrustPosture::Governed,
            presentation::TuiTrustPosture::Unsandboxed => {
                presentation::TuiTrustPosture::Unsandboxed
            }
        };
        self.set_trust_posture(next)
    }

    fn set_trust_posture(
        &mut self,
        target: presentation::TuiTrustPosture,
    ) -> Option<FileBackedAction> {
        if self
            .trust_posture_label
            .as_deref()
            .is_some_and(presentation::is_unsandboxed_posture)
            || target == presentation::TuiTrustPosture::Unsandboxed
        {
            self.notice = Some(Notice::warning(
                "Started with --unsafe-host-account; runtime trust posture switching is disabled.",
            ));
            return None;
        }
        if self.turn_active() || self.pending_yield.is_some() {
            self.notice = Some(Notice::warning(
                "Wait for or interrupt the active turn before switching trust posture.",
            ));
            return None;
        }
        match target {
            presentation::TuiTrustPosture::Smart => {
                self.trust_posture_label = Some("smart".to_string());
                self.refresh_welcome_header();
                let msg = super::notice::TRUST_SMART_NOTICE;
                self.notice = Some(msg.into());
                Some(FileBackedAction::MachineCtl {
                    command: "trust-posture confined-smart".to_string(),
                    success_notice: msg.to_string(),
                })
            }
            presentation::TuiTrustPosture::Trust => {
                self.trust_posture_label = Some("trust".to_string());
                self.refresh_welcome_header();
                let msg = super::notice::TRUST_TRUSTED_NOTICE;
                self.notice = Some(msg.into());
                Some(FileBackedAction::MachineCtl {
                    command: "trust-posture confined-trusted".to_string(),
                    success_notice: msg.to_string(),
                })
            }
            presentation::TuiTrustPosture::Governed => {
                self.trust_posture_label = None;
                self.refresh_welcome_header();
                let msg = super::notice::TRUST_GOVERNED_NOTICE;
                self.notice = Some(msg.into());
                Some(FileBackedAction::MachineCtl {
                    command: "trust-posture governed".to_string(),
                    success_notice: msg.to_string(),
                })
            }
            presentation::TuiTrustPosture::Unsandboxed => None,
        }
    }

    fn new_session_command(&mut self) -> Option<FileBackedAction> {
        if self.turn_active() || self.pending_yield.is_some() {
            self.notice = Some(Notice::warning(
                "Wait for or interrupt the active turn before /new.",
            ));
            return None;
        }
        self.clear_local_receipts();
        self.transcript.clear();
        self.turn_prompts.clear();
        self.action_cells.clear();
        self.projected_actions.clear();
        self.running_tools.clear();
        self.plan = UiPlanSnapshot::empty();
        self.plan_owners.clear();
        self.plan_revision = 0;
        self.thinking = UiThinkingSnapshot::idle();
        self.usage = super::super::usage::UsageProjection::default();
        self.budget = super::super::budget::BudgetProjection::default();
        self.reconciler = StreamReconciler::new();
        self.pending_remote_turn_start = None;
        self.clear_late_thinking_latch();
        self.scrollback_front_is_partial = false;
        self.last_input_failed = false;
        self.last_diagnostic_notice = None;
        self.auto_continue_on_empty_cancel = false;
        self.input_intent = InputIntent::Agent;
        self.history_draft_intent = None;
        self.notice = Some("Started a fresh session.".into());
        Some(FileBackedAction::MachineCtl {
            command: "reset-session".to_string(),
            success_notice: "Started a fresh session.".to_string(),
        })
    }
    pub(super) fn handle_completion_input(
        &mut self,
        key: KeyEvent,
        pending_input: bool,
        has_pending_submission: bool,
    ) -> std::ops::ControlFlow<Option<FileBackedAction>> {
        let plain_enter = key.code == KeyCode::Enter
            && !key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
        if pending_input
            || self.input_intent == InputIntent::Command
            || (self.input_intent == InputIntent::ForceAgent
                && self
                    .completion
                    .as_ref()
                    .is_some_and(|state| state.kind == completion::CompletionKind::Command))
        {
            self.completion = None;
        } else if plain_enter
            && self.confirmation.is_none()
            && self.exact_slash_command_match().is_some_and(|exact| {
                self.completion.as_ref().is_none_or(|state| {
                    state.kind != completion::CompletionKind::Command
                        || state
                            .selected_candidate()
                            .is_some_and(|candidate| candidate.value == exact)
                })
            })
        {
            self.completion = None;
            return std::ops::ControlFlow::Break(self.handle_submit());
        } else if plain_enter
            && self.confirmation.is_none()
            && self
                .completion
                .as_ref()
                .is_some_and(|state| state.kind == completion::CompletionKind::Command)
        {
            self.accept_command_completion_for_submit();
            return std::ops::ControlFlow::Break(self.handle_submit());
        } else if self.completion.is_some()
            && ((key.code == KeyCode::Esc
                && !self.interruptible_work_active(has_pending_submission)
                && {
                    self.dismiss_completion();
                    true
                })
                || (key.code != KeyCode::Esc && self.consume_completion_key(key)))
        {
            return std::ops::ControlFlow::Break(None);
        }
        std::ops::ControlFlow::Continue(())
    }

    /// Close the completion menu. A draft that is only the bare trigger
    /// (`/`, `$`, `@`) is cleared too, so a later retype cannot become `//cmd`.
    fn dismiss_completion(&mut self) {
        self.completion = None;
        if matches!(self.composer.text(), "/" | "$" | "@") {
            self.composer.set_text("");
        }
    }

    pub(in crate::file_backed) fn consume_completion_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Up => {
                if let Some(state) = self.completion.as_mut() {
                    state.move_up();
                }
                true
            }
            KeyCode::Down => {
                if let Some(state) = self.completion.as_mut() {
                    state.move_down();
                }
                true
            }
            KeyCode::Tab => {
                self.accept_completion();
                true
            }
            KeyCode::Enter
                if !key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.accept_completion();
                true
            }
            _ => false,
        }
    }

    pub(in crate::file_backed) fn accept_completion(&mut self) {
        let Some(state) = self.completion.take() else {
            return;
        };
        if let Some(candidate) = state.selected_candidate() {
            let value = candidate.value.clone();
            let (new_text, cursor) = completion::apply(self.composer.text(), &state, &value);
            self.composer.set_text_with_cursor(new_text, cursor);
        }
        self.refresh_completion();
    }

    pub(in crate::file_backed) fn refresh_completion(&mut self) {
        if self.pending_yield.is_some() || self.input_intent == InputIntent::Command {
            self.completion = None;
            return;
        }
        self.completion = completion::detect(
            self.composer.text(),
            self.composer.cursor(),
            &self.completion_sources,
        )
        .filter(|state| {
            self.input_intent != InputIntent::ForceAgent
                || state.kind != completion::CompletionKind::Command
        });
    }
}
