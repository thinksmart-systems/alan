//! Fail-closed global idle detection and Update Strategy modal for `Alan.app`.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use nsh_core::prelude::*;

use super::{IdleUpdateAction, UpdatePolicy, UpdateState};
use crate::components::*;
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
            if !inst.managed {
                continue;
            }
            let work = inst.work();
            running += work.running;
            waiting += work.waiting;
            partial |= work.partial;
            active_children += active_child_count(inst);
            pending_writes += inst.writes.len();
            let has_live_output = store
                .live_output
                .with(|m| m.get(inst.key()).is_some_and(|s| !s.is_empty()));
            if is_non_empty_ephemeral(inst, has_live_output)
                || has_non_empty_ephemeral_scoped(store, inst, has_live_output)
            {
                ephemeral_sessions += 1;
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

    let has_unsent_drafts = !store.draft.with(|s| s.trim().is_empty())
        || !store.mount_chips.with(Vec::is_empty)
        || !store.answer_draft.with(|s| s.trim().is_empty())
        || store.desktop.has_unsent_drafts()
        || !store.mcp_json_draft.with(|s| s.trim().is_empty())
        || !store.workstream_name.with(|s| s.trim().is_empty())
        || !store.workstream_scope.with(|s| s.trim().is_empty());
    if has_unsent_drafts {
        blockers.push("unsent draft(s)".into());
    }

    let has_open_form = store.workstream_form_open.get()
        || store.open_prompt.with(Option::is_some)
        || store.confirm_action.with(Option::is_some)
        || store.desktop.delegation.get()
        || store.desktop.resuming.with(Option::is_some)
        || (store.settings_open.get()
            && matches!(
                store.settings_tab.get(),
                SettingsTab::Routing | SettingsTab::Accounts
            )
            && store.custom_endpoint_form_open.get());
    if has_open_form {
        blockers.push("open form or dialog".into());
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

/// Update strategy modal/sheet shown when clicking the System Bar update pill or
/// Install while work is active, or when inspecting/cancelling a deferred update.
pub(crate) fn update_strategy_modal(store: Store) -> View {
    let sheet = card()
        .w(px(450.0))
        .rounded(px(R_MD))
        .p(px(20.0))
        .gap(px(14.0))
        .border_color(ink::line_strong)
        .shadow(floating())
        .child(title(move || {
            store.update.with(|st| {
                if let Some(ver) = &st.applied_version {
                    if st.pending_auto_restart {
                        format!("Restart Alan v{ver} when idle")
                    } else {
                        format!("Restart to apply Alan v{ver}?")
                    }
                } else if let Some(n) = &st.notice {
                    if st.is_deferred_update() {
                        format!("Update Alan v{} when idle", n.latest_version)
                    } else {
                        format!("Update Alan to v{}?", n.latest_version)
                    }
                } else {
                    "Software update".into()
                }
            })
        }))
        .child(body(move || {
            let blockers = idle_blockers(store);
            let is_restart = store.update.with(|st| st.applied_version.is_some());
            let deferred = store.update.with(|st| st.is_deferred_update());
            let action_word = if is_restart {
                "restarting"
            } else {
                "updating and restarting"
            };
            if blockers.is_empty() {
                if deferred {
                    format!(
                        "Alan is globally idle and will begin {action_word} after the quiet window completes."
                    )
                } else {
                    format!("Alan is currently idle and ready for {action_word}.")
                }
            } else {
                let list = blockers
                    .iter()
                    .map(|b| format!("• {b}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!(
                    "Work is currently active:\n{list}\n\nChoosing \"when idle\" waits until all work, requests, drafts, and ephemeral sessions settle for {}s before {action_word}.",
                    IDLE_DEBOUNCE.as_secs()
                )
            }
        }))
        .child(divider_h())
        .child(dynamic(move || {
            let st = store.update.get();
            let is_restart = st.applied_version.is_some();
            let deferred = st.is_deferred_update();
            let now_label = if is_restart {
                "Restart now"
            } else {
                "Update now"
            };
            let idle_label = if is_restart {
                "Restart when idle"
            } else {
                "Update when idle"
            };
            if deferred {
                row()
                    .gap(px(8.0))
                    .child(view().flex_1())
                    .child(button("Later", Tone::Quiet, move || {
                        store.close_update_modal();
                    }))
                    .child(button("Cancel deferred", Tone::Plain, move || {
                        store.cancel_deferred_update();
                        store.close_update_modal();
                    }))
                    .child(button_sized(
                        now_label,
                        Tone::Primary,
                        BtnSize::Md,
                        move || {
                            store.close_update_modal();
                            if is_restart {
                                store.restart_after_update();
                            } else {
                                store.start_update_apply();
                            }
                        },
                    ))
            } else {
                row()
                    .gap(px(8.0))
                    .child(view().flex_1())
                    .child(button("Later", Tone::Quiet, move || {
                        store.close_update_modal();
                    }))
                    .child(button(now_label, Tone::Plain, move || {
                        store.close_update_modal();
                        if is_restart {
                            store.restart_after_update();
                        } else {
                            store.start_update_apply();
                        }
                    }))
                    .child(button_sized(
                        idle_label,
                        Tone::Primary,
                        BtnSize::Md,
                        move || {
                            store.queue_update_when_idle();
                            store.close_update_modal();
                        },
                    ))
            }
        }));

    let backdrop = crate::backdrop_view().on_press(move || store.close_update_modal());
    crate::centered_layer(
        backdrop,
        crate::tactile::reveal(
            sheet,
            0.0,
            -6.0,
            Some(0.97),
            crate::tactile::PALETTE_MS,
            false,
        ),
    )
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

    pub fn open_update_modal(self) {
        self.update_modal_open.set(true);
    }

    pub fn close_update_modal(self) {
        self.update_modal_open.set(false);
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

    /// User-initiated Install: runs immediately if globally idle, otherwise opens
    /// the Update strategy modal so active work is never interrupted silently.
    pub fn request_update_install(self) {
        if untracked(|| is_globally_idle(self)) {
            self.start_update_apply();
        } else {
            self.open_update_modal();
        }
    }

    /// User-initiated Restart: restarts immediately if globally idle, otherwise
    /// opens the Update strategy modal.
    pub fn request_update_restart(self) {
        if untracked(|| is_globally_idle(self)) {
            self.restart_after_update();
        } else {
            self.open_update_modal();
        }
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
