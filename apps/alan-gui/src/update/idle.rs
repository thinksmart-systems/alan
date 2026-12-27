//! Fail-closed global idle detection for `Alan.app` updates.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use nsh_core::prelude::*;

use super::{IdleUpdateAction, UpdatePolicy, UpdateState};
use crate::state::{Instance, Link, SettingsTab, Store};

/// Sustained global idle quiet window required before auto-installing or auto-restarting.
pub const IDLE_DEBOUNCE: Duration = Duration::from_secs(20);

fn is_ephemeral_instance(inst: &Instance) -> bool {
    inst.ephemeral || inst.snap.history.as_ref().is_some_and(|h| h.ephemeral)
}

fn is_non_empty_ephemeral(inst: &Instance, has_live_output: bool) -> bool {
    if !inst.managed || !is_ephemeral_instance(inst) {
        return false;
    }
    if inst.link != Link::Live || !inst.snap_current() {
        return true;
    }
    has_live_output
        || !inst.live.is_empty()
        || !inst.writes.is_empty()
        || !inst.snap.messages.is_empty()
        || !inst.snap.actions.is_empty()
        || inst.snap.peers.iter().any(|p| !p.messages.is_empty())
}

fn has_non_empty_ephemeral_scoped(store: Store, inst: &Instance, has_live_output: bool) -> bool {
    if !inst.managed {
        return false;
    }
    let agents: Vec<String> = store.ephemeral_scoped_agents.with(|list| {
        list.iter()
            .filter(|(b, _)| b == inst.key())
            .map(|(_, a)| a.clone())
            .collect()
    });
    if agents.is_empty() {
        return false;
    }
    if inst.link != Link::Live || !inst.snap_current() {
        return true;
    }
    agents.into_iter().any(|agent_path| {
        let live_proc = inst
            .snap
            .processes
            .iter()
            .find(|p| p.agent_path == agent_path);
        if live_proc.is_some_and(|p| p.status == "exited") {
            return false;
        }
        if inst.agent_path() == agent_path {
            has_live_output
                || !inst.live.is_empty()
                || !inst.writes.is_empty()
                || !inst.snap.messages.is_empty()
                || !inst.snap.actions.is_empty()
        } else {
            // Fail closed if the peer has not been observed yet or has retained messages.
            match inst.snap.peers.iter().find(|p| p.path == agent_path) {
                Some(peer) => !peer.messages.is_empty(),
                None => true,
            }
        }
    })
}

fn active_child_count(inst: &Instance) -> usize {
    if inst.snap.root_agent.is_empty() {
        return 0;
    }
    // Count only delegated child processes (`parent_pid.is_some()`). Independent
    // top-level scoped sessions (`parent_pid.is_none()`) remain alive while idle
    // and have their running/waiting state tracked separately by `inst.work()`.
    inst.snap
        .processes
        .iter()
        .filter(|p| {
            p.agent_path != inst.snap.root_agent && p.status != "exited" && p.parent_pid.is_some()
        })
        .count()
}

/// Collect all active blockers preventing an idle-safe auto-update or restart.
///
/// Strictly fail-closed using existing owner-backed state only:
/// - zero running/starting/restoring managed hosts (including queued submissions, active children,
///   in-flight writes, or stale/incomplete snapshots)
/// - zero pending `Needs You` requests (`store.attention().is_empty()`)
/// - zero `active` external agent delegations (`snap.delegation == Some(("takeover", _))`)
/// - zero unsent non-empty drafts or non-empty ephemeral managed sessions
pub fn idle_blockers(store: Store) -> Vec<String> {
    let mut blockers = Vec::new();

    let waking = store.waking_projects.with(HashSet::len);
    if waking > 0 {
        blockers.push(format!("{waking} starting host(s)"));
    }

    let restoring = store.restoring_inflight.get();
    if restoring > 0 {
        blockers.push(format!("{restoring} restoring workspace(s)"));
    }

    let stopping = store.stopping.get();
    let mounting = store.mounting.with(HashSet::len);
    if stopping > 0 || mounting > 0 {
        blockers.push("host shutdown or mount in progress".into());
    }

    if store.has_queued_start_prompts() {
        blockers.push("queued startup prompt(s)".into());
    }

    let mut running = 0usize;
    let mut waiting = 0usize;
    let mut active_children = 0usize;
    let mut pending_writes = 0usize;
    let mut partial = false;
    let mut ephemeral_sessions = 0usize;
    let mut active_delegations = 0usize;

    let vm_identity = store.workstation.with(|w| {
        w.status
            .as_ref()
            .map(|s| (s.boot_id.clone(), s.endpoint_dir.clone()))
    });

    store.instances.with(|list| {
        for inst in list {
            if matches!(inst.snap.delegation, Some(("takeover", _))) {
                active_delegations += 1;
            }
            active_delegations += inst
                .snap
                .peers
                .iter()
                .filter(|p| matches!(p.delegation, Some(("takeover", _))))
                .count();
            let is_remote = inst.candidate.status.owner_kind == "remote_proxy"
                || store
                    .remote
                    .with(|r| r.attachment_for_boot(inst.key()).is_some());
            let is_vm = vm_identity.as_ref().is_some_and(|(boot_id, endpoint)| {
                boot_id.as_deref() == Some(inst.key())
                    || endpoint
                        .as_ref()
                        .is_some_and(|dir| crate::state::same_dir(dir, &inst.candidate.runtime_dir))
            });
            if !inst.managed && !is_remote && !is_vm {
                continue;
            }
            let work = inst.work();
            running += work.running;
            waiting += work.waiting;
            partial |= work.partial;
            active_children += active_child_count(inst);
            pending_writes += inst.writes.len();
            if inst.managed {
                let has_live_output = store
                    .live_output
                    .with(|m| m.get(inst.key()).is_some_and(|s| !s.is_empty()));
                if is_non_empty_ephemeral(inst, has_live_output)
                    || has_non_empty_ephemeral_scoped(store, inst, has_live_output)
                {
                    ephemeral_sessions += 1;
                }
            }
        }
    });

    if running > 0 {
        blockers.push(format!("{running} running agent(s)"));
    }
    if waiting > 0 {
        blockers.push(format!("{waiting} queued/waiting submission(s)"));
    }
    if active_children > 0 {
        blockers.push(format!("{active_children} active child agent(s)"));
    }
    if pending_writes > 0 {
        blockers.push(format!("{pending_writes} pending submission(s)"));
    }
    if partial {
        blockers.push("host status incomplete".into());
    }

    let attention = store.attention().len();
    if attention > 0 {
        blockers.push(format!("{attention} pending Needs You request(s)"));
    }

    if active_delegations > 0 {
        blockers.push(format!(
            "{active_delegations} active external delegation(s)"
        ));
    }

    if store.companion.with(|c| c.tier.is_active() || c.activating) {
        blockers.push("Companion mode active".into());
    }

    if store.workstation.with(|w| w.is_busy()) {
        blockers.push("Workstation VM operation in progress".into());
    }

    if store.browser.with(|b| b.open) {
        blockers.push("Browser Takeover viewport open".into());
    }

    let (remote_busy, remote_attachments) =
        store.remote.with(|r| (r.is_busy(), r.attachments.len()));
    if remote_busy {
        blockers.push("Remote operation in progress".into());
    }
    if remote_attachments > 0 {
        blockers.push(format!("{remote_attachments} remote attachment(s)"));
    }

    let has_qm_drafts = store.quartermaster.with(|qm| {
        !qm.mcp_json_draft.trim().is_empty()
            || !qm.install_dir_draft.trim().is_empty()
            || !qm.install_name_draft.trim().is_empty()
            || !qm.secret_draft.trim().is_empty()
            || !qm.search_query.trim().is_empty()
            || !qm.stage_preview.is_empty()
            || !qm.phase2.discover_query.trim().is_empty()
            || !qm.phase2.tap_alias_draft.trim().is_empty()
            || !qm.phase2.tap_url_draft.trim().is_empty()
    });
    let has_memory_drafts = store.memory.with(|m| !m.query.trim().is_empty());
    let has_unsent_drafts = !store.draft.with(|s| s.trim().is_empty())
        || !store.mount_chips.with(Vec::is_empty)
        || !store.answer_draft.with(|s| s.trim().is_empty())
        || store.desktop.has_unsent_drafts()
        || has_qm_drafts
        || has_memory_drafts
        || !store.workstream_name.with(|s| s.trim().is_empty())
        || !store.workstream_scope.with(|s| s.trim().is_empty());
    if has_unsent_drafts {
        blockers.push("unsent draft(s)".into());
    }

    let has_qm_open_form = store.quartermaster.with(|qm| {
        qm.install_open
            || qm.secret_target_id.is_some()
            || qm.phase2.pending_tofu.is_some()
            || (store.quartermaster_open.get()
                && qm.phase2.section == crate::quartermaster::QuartermasterSection::Reviews
                && !qm.phase2.staged_reviews.is_empty())
    });
    let has_open_form = store.workstream_form_open.get()
        || store.open_prompt.with(Option::is_some)
        || store.confirm_action.with(Option::is_some)
        || store.desktop.delegation.get()
        || store.desktop.resuming.with(Option::is_some)
        || has_qm_open_form
        || (store.settings_open.get()
            && matches!(
                store.settings_tab.get(),
                SettingsTab::Routing | SettingsTab::Accounts
            )
            && store.custom_endpoint_form_open.get());
    if has_open_form {
        blockers.push("open form or dialog".into());
    }

    if store.quartermaster.with(|qm| qm.mutating) {
        blockers.push("Quartermaster operation in progress".into());
    }

    if store.cli_busy.get() {
        blockers.push("CLI operation in progress".into());
    }

    if ephemeral_sessions > 0 {
        blockers.push(format!(
            "{ephemeral_sessions} non-empty ephemeral session(s)"
        ));
    }

    blockers
}

/// Returns `true` only when every global idle invariant passes with zero blockers.
pub fn is_globally_idle(store: Store) -> bool {
    idle_blockers(store).is_empty()
}

pub fn format_blocker_summary(blockers: &[String]) -> String {
    if blockers.is_empty() {
        "Globally idle".into()
    } else {
        blockers.join(" · ")
    }
}

impl Store {
    /// Install the reactive global-idle monitor driving `AutoWhenIdle` and
    /// one-time "Update when idle" requests.
    pub fn install_idle_update_monitor(self) {
        effect(move || {
            let wants = self.update.with(|st| st.wants_idle_monitoring());
            if !wants {
                return;
            }
            let quitting = self.quitting.get() || self.confirm_quit.get();
            let globally_idle = !quitting && is_globally_idle(self);
            self.evaluate_idle_update(globally_idle, false);
        });
    }

    pub(super) fn evaluate_idle_update(self, globally_idle: bool, from_timer: bool) {
        let now = Instant::now();
        let (action, mutated) = self.update.with_untracked(|st| {
            let mut preview = st.clone();
            preview.step_idle_update(globally_idle, now, IDLE_DEBOUNCE)
        });
        if mutated {
            self.update.update(|st| {
                let _ = st.step_idle_update(globally_idle, now, IDLE_DEBOUNCE);
            });
        }
        match action {
            IdleUpdateAction::None => {
                if !globally_idle {
                    self.idle_update_timer.with(|(seq, armed)| {
                        *seq = seq.wrapping_add(1);
                        *armed = false;
                    });
                }
            }
            IdleUpdateAction::Wait(remaining) => {
                let already_armed = self.idle_update_timer.with(|(_, armed)| *armed);
                if !already_armed || from_timer {
                    let seq = self.idle_update_timer.with(|(s, armed)| {
                        *s = s.wrapping_add(1);
                        *armed = true;
                        *s
                    });
                    drop(set_timeout(remaining, move || {
                        self.poll_idle_update(seq);
                    }));
                }
            }
            IdleUpdateAction::StartApply => {
                self.idle_update_timer.with(|(seq, armed)| {
                    *seq = seq.wrapping_add(1);
                    *armed = false;
                });
                self.start_update_apply_internal(true);
            }
            IdleUpdateAction::TriggerRestart => {
                self.idle_update_timer.with(|(seq, armed)| {
                    *seq = seq.wrapping_add(1);
                    *armed = false;
                });
                let still_idle = untracked(|| {
                    !self.quitting.get_untracked()
                        && !self.confirm_quit.get_untracked()
                        && is_globally_idle(self)
                });
                if still_idle {
                    self.restart_after_update();
                } else {
                    self.update.update(|st| {
                        st.pending_auto_restart = true;
                        st.idle_since = None;
                    });
                }
            }
        }
    }

    fn poll_idle_update(self, expected_seq: u64) {
        let matched = self.idle_update_timer.with(|(seq, armed)| {
            if *seq != expected_seq {
                return false;
            }
            *armed = false;
            true
        });
        if !matched {
            return;
        }
        let globally_idle = untracked(|| {
            !self.quitting.get_untracked()
                && !self.confirm_quit.get_untracked()
                && is_globally_idle(self)
        });
        self.evaluate_idle_update(globally_idle, true);
    }

    /// Update the persisted `UpdatePolicy` (`Manual` | `AutoWhenIdle`).
    pub fn set_update_policy(self, policy: UpdatePolicy) {
        let changed = self.update.with_untracked(|st| st.policy != policy);
        if !changed {
            return;
        }
        self.update.update(|st| {
            st.policy = policy;
            st.auto_paused_version = None;
            if policy == UpdatePolicy::Manual {
                st.auto_apply_in_flight = false;
                if !st.deferred_when_idle {
                    st.pending_auto_restart = false;
                    st.idle_since = None;
                }
            }
        });
        self.persist_prefs();
    }

    /// Queue a one-time deferred update or restart for when Alan becomes globally idle.
    pub fn queue_update_when_idle(self) {
        self.update.update(UpdateState::queue_deferred_update);
        let ver = self.update.with_untracked(|st| {
            st.applied_version
                .clone()
                .or_else(|| st.notice.as_ref().map(|n| n.latest_version.clone()))
        });
        if let Some(v) = ver {
            self.toast
                .set(Some((format!("Queued Alan v{v} for when idle"), true)));
        }
    }

    /// Cancel any deferred update or pending auto-restart.
    pub fn cancel_deferred_update(self) {
        self.idle_update_timer.with(|(s, armed)| {
            *s = s.wrapping_add(1);
            *armed = false;
        });
        self.update.update(UpdateState::cancel_deferred_update);
        self.toast
            .set(Some(("Cancelled deferred update".into(), true)));
    }

    /// Reactive status copy for Settings -> General -> Update policy.
    pub fn update_policy_subtitle(self) -> String {
        let st = self.update.get();
        let blockers = idle_blockers(self);
        if st.applying && st.auto_apply_in_flight {
            return if blockers.is_empty() {
                "Installing update while idle…".into()
            } else {
                format!(
                    "Installing update — restart held until idle ({})",
                    format_blocker_summary(&blockers)
                )
            };
        }
        if st.pending_auto_restart {
            let ver = st.applied_version.as_deref().unwrap_or("update");
            return if blockers.is_empty() {
                format!("v{ver} installed — globally idle, restarting after quiet window…")
            } else {
                format!(
                    "Restart for v{ver} deferred — blocked by: {}",
                    format_blocker_summary(&blockers)
                )
            };
        }
        if st.wants_idle_apply() {
            let ver = st
                .notice
                .as_ref()
                .map(|n| n.latest_version.as_str())
                .unwrap_or("update");
            return if blockers.is_empty() {
                format!("v{ver} queued — globally idle, starting after quiet window…")
            } else {
                format!(
                    "v{ver} deferred until idle — blocked by: {}",
                    format_blocker_summary(&blockers)
                )
            };
        }
        match st.policy {
            UpdatePolicy::Manual => {
                "Manual installs only when you click Update or choose \"Update when idle\".".into()
            }
            UpdatePolicy::AutoWhenIdle => format!(
                "Automatically installs and restarts after {}s of global idle.",
                IDLE_DEBOUNCE.as_secs()
            ),
        }
    }

    /// Reactive tooltip for the System Bar update pill.
    pub fn update_pill_tooltip(self) -> String {
        let st = self.update.get();
        if st.is_deferred_update() {
            let blockers = idle_blockers(self);
            if blockers.is_empty() {
                "Globally idle — waiting for quiet window. Click to update now or cancel.".into()
            } else {
                format!(
                    "Waiting for idle ({}). Click to update now or cancel.",
                    format_blocker_summary(&blockers)
                )
            }
        } else {
            st.subtitle()
        }
    }
}
