//! Quit-time workspace snapshotting and automatic checkpoint-only launch restore.
//!
//! Strictly adheres to Alan's everything-is-file architecture:
//! - Runtime continuity (`rollout_id`, `ephemeral`, `grants`) is sourced over `aP`
//!   from `/agent/history/catalog` and `/mnt/host-mount/grants`.
//! - Client-local UI restore state is stored as plain files in `gui-session/`.
//! - Automatic launch restore only opens saved checkpoints in idle/paused state
//!   and never auto-submits drafts or replays interrupted work.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use nsh_core::prelude::*;
use nsh_ui_sdk::AgentChoice;

use crate::agent_bridge::ids;
use crate::components::*;
use crate::desktop::Target;
use crate::host_runner::{LaunchMode, ManagedHost, Posture, ReifiedMount, project_label};
use crate::session_snapshot::{
    RestoreSlot, RestoreSlotMeta, SessionSnapshot, clear_snapshot, finalize_shutdown,
    load_snapshot, save_snapshot,
};
use crate::state::{Instance, Store, same_dir, spawn_detached};
use crate::worker::{Intent, Key};

const MAX_CONCURRENT_RESTORES: usize = 2;

/// Tracks `boot_id -> slot_id`, restored saved grant IDs before `saved_grants` loads,
/// and accumulated shutdown failures across overlapping drain batches.
#[derive(Default)]
pub(crate) struct QuitSnapshotTracker {
    pub mounts: HashMap<(Key, String), Vec<String>>,
    pub pending_resume: HashMap<(String, String), String>,
    pub scoped: HashMap<(Key, String), (String, String)>,
    pub boot_to_slot: HashMap<Key, String>,
    pub seeded_grants: HashMap<Key, Vec<String>>,
    pub failed_slots: HashSet<String>,
    pub any_error: bool,
    pub active: bool,
}

impl QuitSnapshotTracker {
    pub fn prepare_resume(&mut self, r: &mut crate::client::ResumeSelection) {
        r.request_id = self
            .pending_resume
            .entry((r.scope.clone(), r.source.clone()))
            .or_insert_with(crate::client::fresh_uuid_v4)
            .clone();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RestoreSlotStatus {
    Restoring,
    Reconnected,
    Failed { message: String, dir_exists: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreSlotState {
    pub slot: RestoreSlot,
    pub status: RestoreSlotStatus,
}

#[allow(
    dead_code,
    reason = "retained for session restore UI banners once canonical rollout resume is wired"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestoreNotice {
    InterruptedWhileRunning,
    WaitingForInput,
    ShutdownUnverified,
}

impl RestoreNotice {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InterruptedWhileRunning => {
                "Interrupted while running on previous quit — restored to latest checkpoint. Nothing was replayed automatically."
            }
            Self::WaitingForInput => {
                "Waiting for input when closed — review context before continuing."
            }
            Self::ShutdownUnverified => {
                "Previous shutdown was not verified — check saved work before continuing."
            }
        }
    }

    #[allow(
        dead_code,
        reason = "retained for session restore UI banners once canonical rollout resume is wired"
    )]
    pub(crate) fn from_slot(slot: &RestoreSlot) -> Option<Self> {
        if !slot.meta.shutdown_verified {
            Some(Self::ShutdownUnverified)
        } else if slot.meta.was_running {
            Some(Self::InterruptedWhileRunning)
        } else if slot.meta.had_pending_requests {
            Some(Self::WaitingForInput)
        } else {
            None
        }
    }
}

fn instance_is_ephemeral(instance: &Instance) -> bool {
    instance.ephemeral || instance.snap.history.as_ref().is_some_and(|h| h.ephemeral)
}

impl Store {
    /// Toggle `reopen_on_launch` preference and persist `gui-prefs.json`.
    pub(crate) fn set_reopen_on_launch(&self, enabled: bool) {
        self.reopen_on_launch.set(enabled);
        self.persist_prefs();
    }

    /// Build a `SessionSnapshot` from currently open managed non-ephemeral instances.
    /// Returns `(snapshot, boot_id -> slot_id)` for two-phase shutdown verification.
    pub(crate) fn build_session_snapshot(&self) -> (SessionSnapshot, HashMap<Key, String>) {
        let (tile_boots, focused_boot) = self.desktop_boot_order();
        let instances = self.instances.get_untracked();
        let projects = self.projects.get_untracked();
        let saved_grants = self.saved_grants.get_untracked();
        let active_stage = self.stage_tab.get_untracked().to_wire().to_string();

        let mut ordered_boots: Vec<Key> = Vec::new();
        for boot in tile_boots {
            if !ordered_boots.contains(&boot) {
                ordered_boots.push(boot);
            }
        }
        for inst in &instances {
            let key = inst.key().to_string();
            if !ordered_boots.contains(&key) {
                ordered_boots.push(key);
            }
        }

        let mut slots = Vec::new();
        let mut boot_to_slot = HashMap::new();
        let mut focused_slot = None;

        for boot in ordered_boots {
            let Some(inst) = instances.iter().find(|i| i.key() == boot) else {
                continue;
            };
            if !inst.managed || instance_is_ephemeral(inst) {
                continue;
            }
            let Some(project_dir) = inst.project_dir.clone() else {
                continue;
            };
            let slot_id = format!("slot-{}", slots.len());
            if focused_boot.as_deref() == Some(boot.as_str())
                || (focused_boot.is_none()
                    && self.focus.get_untracked().as_deref() == Some(boot.as_str()))
            {
                focused_slot = Some(slot_id.clone());
            }
            let project_key = projects
                .iter()
                .find(|p| same_dir(&p.canonical_root_path, &project_dir))
                .map(|p| p.project_key.clone());
            let work = inst.work();
            let (draft_text, stage_tab) =
                self.draft_and_stage_for_agent(&boot, &inst.snap.root_agent, true, &active_stage);
            let posture = Posture::from_wire(&inst.posture)
                .unwrap_or(Posture::Governed)
                .to_wire()
                .to_string();

            let raw_grant_ids = inst
                .snap
                .history
                .as_ref()
                .map(|h| h.grant_ids.clone())
                .unwrap_or_default();
            // Only forward active IDs that correspond to non-revoked System Store
            // saved grants (`--grant <id>`); auto-mounted cwd UUIDs are re-mounted
            // automatically by `alan host serve --cwd`. If `saved_grants` has not
            // finished loading yet, fall back to known restored grant IDs for this boot.
            let grant_ids = if !saved_grants.is_empty() {
                raw_grant_ids
                    .into_iter()
                    .filter(|id| saved_grants.iter().any(|g| !g.revoked && g.id == *id))
                    .collect()
            } else {
                let seeded = self
                    .quit_snapshot_slots
                    .with(|t| t.seeded_grants.get(&boot).cloned())
                    .unwrap_or_default();
                if raw_grant_ids.is_empty() {
                    seeded
                } else {
                    raw_grant_ids
                        .into_iter()
                        .filter(|id| seeded.contains(id))
                        .collect()
                }
            };

            slots.push(RestoreSlot {
                id: slot_id.clone(),
                meta: RestoreSlotMeta {
                    draft_only: false,
                    view: self.session_view(inst, &inst.snap.root_agent),
                    project_key,
                    project_dir,
                    session_scope: None,
                    rollout_id: inst
                        .snap
                        .history
                        .as_ref()
                        .filter(|h| h.session_scope.is_none())
                        .and_then(|h| h.current_rollout_id.clone()),
                    posture,
                    grant_ids,
                    stage_tab,
                    was_running: work.running > 0,
                    had_pending_requests: work.waiting > 0,
                    shutdown_verified: false,
                },
                draft_text,
            });
            boot_to_slot.insert(boot, slot_id);
        }

        // Snapshot non-ephemeral scoped Workstreams opened inside the shared canonical host.
        let scoped = self.scoped_workstreams.with(|list| list.clone());
        for crate::state::ScopedWorkstream {
            boot,
            agent: agent_path,
            dir: project_dir,
            posture: ws_posture,
            project_key,
            .. // The Host pins the launch grant in session_scope.
        } in scoped
        {
            if self.is_ephemeral_scoped_agent(&boot, &agent_path) {
                continue;
            }
            let Some(inst) = instances.iter().find(|i| i.key() == boot) else {
                continue;
            };
            let slot_id = format!("slot-{}", slots.len());
            if focused_boot.as_deref() == Some(boot.as_str()) && inst.agent_path() == agent_path {
                focused_slot = Some(slot_id.clone());
            }
            let work = inst.work();
            let (draft_text, stage_tab) =
                self.draft_and_stage_for_agent(&boot, &agent_path, false, &active_stage);
            let posture = Posture::from_wire(&ws_posture)
                .unwrap_or(Posture::Governed)
                .to_wire()
                .to_string();
            let (session_scope, rollout_id) = self
                .quit_snapshot_slots
                .with(|t| t.scoped.get(&(boot.clone(), agent_path.clone())).cloned())
                .unzip();
            slots.push(RestoreSlot {
                id: slot_id.clone(),
                meta: RestoreSlotMeta {
                    draft_only: false,
                    view: self.session_view(inst, &agent_path),
                    project_key,
                    project_dir,
                    rollout_id,
                    session_scope,
                    posture,
                    grant_ids: self.quit_snapshot_slots.with(|t| {
                        t.mounts
                            .get(&(boot.clone(), agent_path.clone()))
                            .cloned()
                            .unwrap_or_default()
                    }),
                    stage_tab,
                    was_running: work.running > 0,
                    had_pending_requests: work.waiting > 0,
                    shutdown_verified: false,
                },
                draft_text,
            });
            boot_to_slot.entry(boot).or_insert(slot_id);
        }

        // Preserve any unresolved (failed or still-restoring) slots so their
        // pointers and unsent drafts are never lost on a subsequent Quit.
        let mut unresolved: Vec<RestoreSlot> = self
            .restore_slots
            .with_untracked(|map| map.values().map(|entry| entry.slot.clone()).collect());
        unresolved.sort_by(|a, b| a.id.cmp(&b.id));
        for mut pending in unresolved {
            let slot_id = format!("slot-{}", slots.len());
            let Some(active) = self.refresh_recovery_view(&mut pending, &instances) else {
                continue;
            };
            if active {
                focused_slot = Some(slot_id.clone());
            }
            pending.id = slot_id;
            slots.push(pending);
        }

        for draft_text in self.copied_drafts() {
            slots.push(RestoreSlot {
                id: format!("slot-{}", slots.len()),
                meta: RestoreSlotMeta {
                    draft_only: true,
                    shutdown_verified: true,
                    ..Default::default()
                },
                draft_text,
            });
        }
        slots.sort_by_key(|slot| slot.meta.view.as_ref().map_or(usize::MAX, |v| v.position));
        if focused_slot.is_none() {
            focused_slot = slots.first().map(|s| s.id.clone());
        }

        (
            SessionSnapshot {
                layout: self.session_layout(),
                saved_at_unix: SessionSnapshot::now_unix(),
                clean_shutdown: false,
                focused_slot,
                slots,
            },
            boot_to_slot,
        )
    }

    /// Phase 1 of Quit snapshot: write `clean_shutdown: false` before stopping hosts,
    /// or clear `gui-session/` when `reopen_on_launch` is disabled.
    pub(crate) fn capture_quit_snapshot(&self) {
        if !self.reopen_on_launch.get_untracked() {
            self.quit_snapshot_slots
                .with(|t| *t = QuitSnapshotTracker::default());
            clear_snapshot();
            return;
        }
        let (mut snapshot, boot_to_slot) = self.build_session_snapshot();
        if (crate::LAUNCH_OPEN.get().is_some()
            || crate::LAUNCH_ATTACH.get().is_some()
            || crate::LAUNCH_SETTINGS.get().is_some())
            && let Some(previous) = load_snapshot()
        {
            snapshot.keep_unopened_drafts(previous);
        }
        self.quit_snapshot_slots.with(|t| {
            t.boot_to_slot = boot_to_slot;
            t.failed_slots.clear();
            t.any_error = false;
            t.active = true;
        });
        save_snapshot(&snapshot);
    }

    /// Accumulate one drain batch's failures into the quit tracker; finalize the
    /// on-disk snapshot only once the entire shutdown barrier has drained.
    pub(crate) fn record_shutdown_batch(&self, failed_boots: &HashSet<String>, all_clean: bool) {
        if !self.reopen_on_launch.get_untracked() {
            return;
        }
        self.quit_snapshot_slots.with(|t| {
            if !all_clean {
                t.any_error = true;
            }
            for boot in failed_boots {
                if let Some(slot_id) = t.boot_to_slot.get(boot) {
                    t.failed_slots.insert(slot_id.clone());
                }
            }
        });
        self.try_finalize_quit_snapshot();
    }

    /// Finalize `gui-session/` once every in-flight drain, restore, wake, and mount has settled.
    pub(crate) fn try_finalize_quit_snapshot(&self) {
        if !self.quitting.get_untracked()
            || !self.reopen_on_launch.get_untracked()
            || self.shutdown_pending()
        {
            return;
        }
        let finalized = self.quit_snapshot_slots.with(|t| {
            if !t.active {
                return None;
            }
            t.active = false;
            let participating: HashSet<String> = t.boot_to_slot.values().cloned().collect();
            let any_error = t.any_error || !self.stop_failures.with_untracked(Vec::is_empty);
            Some((participating, t.failed_slots.clone(), !any_error))
        });
        if let Some((participating, failed_slots, all_clean)) = finalized {
            finalize_shutdown(&participating, &failed_slots, all_clean);
        }
    }

    pub(crate) fn quit_now(&self) {
        if self.quitting.get_untracked() {
            return;
        }
        self.clear_browser_on_quit();
        self.cancel_workstation_operation();
        self.capture_quit_snapshot();
        self.quitting.set(true);
        self.confirm_quit.set(false);
        self.shutdown_companion();
        crate::control_ipc::shutdown_control_servers();
        let keys: Vec<Key> = self
            .instances
            .with_untracked(|l| l.iter().map(|i| i.key().to_string()).collect());
        for k in keys {
            self.send(Intent::Detach(k));
        }
        let canonical_host = self.canonical_host.with(Option::take);
        let proxies: Vec<crate::remote::RemoteProxy> = self
            .remote_proxies
            .with(|map| map.drain().map(|(_, p)| p).collect());
        self.drain_remote_proxies(proxies);
        let mounts: Vec<ReifiedMount> = self
            .reified_mounts
            .with(|map| map.drain().map(|(_, m)| m).collect());
        self.mounted_paths.update(HashMap::clear);
        if mounts.is_empty() && canonical_host.is_none() {
            self.try_finalize_quit_snapshot();
        } else {
            self.drain_resources(mounts, canonical_host);
        }
        self.finish_shutdown();
    }

    pub(crate) fn shutdown_pending(&self) -> bool {
        self.stopping.get() > 0
            || self.restoring_inflight.get() > 0
            || !self.waking_projects.with(HashSet::is_empty)
            || !self.mounting.with(HashSet::is_empty)
    }

    pub(crate) fn finish_shutdown(&self) {
        if self.quitting.get_untracked() && !self.shutdown_pending() {
            self.try_finalize_quit_snapshot();
            if self.stop_failures.with_untracked(Vec::is_empty) {
                self.relaunch_if_requested();
                nsh_core::element::desktop::quit();
            } else {
                self.clear_pending_relaunch();
            }
        }
    }

    pub(crate) fn drain_resources(
        &self,
        mounts: Vec<ReifiedMount>,
        canonical_host: Option<ManagedHost>,
    ) {
        if mounts.is_empty() && canonical_host.is_none() {
            return;
        }
        let store = *self;
        self.stopping.update(|count| *count += 1);
        spawn_detached(async move {
            let (errors, failed_boots) =
                blocking(move || crate::host_runner::shutdown_all(mounts, canonical_host))
                    .await
                    .unwrap_or_else(|_| (vec!["Shutdown worker failed".into()], HashSet::new()));
            let clean = errors.is_empty();
            if !clean {
                store
                    .stop_failures
                    .update(|failures| failures.extend(errors));
            }
            store.stopping.update(|count| *count -= 1);
            if store.quitting.get_untracked() {
                store.record_shutdown_batch(&failed_boots, clean);
            }
            store.finish_shutdown();
        });
    }

    /// Check if any currently open managed host is ephemeral (for Quit modal copy).
    pub(crate) fn has_ephemeral_managed_host(&self) -> bool {
        self.instances
            .with(|list| list.iter().any(|i| i.managed && instance_is_ephemeral(i)))
    }

    /// Automatically restore saved workspaces from `gui-session/` on startup.
    /// Returns `true` when at least one slot was queued for restoration.
    pub(crate) fn restore_saved_session(&self) -> bool {
        if !self.reopen_on_launch.get_untracked() {
            return false;
        }
        if crate::LAUNCH_SETTINGS.get().is_some() {
            return false;
        }
        let Some(snapshot) = load_snapshot() else {
            return false;
        };
        if crate::LAUNCH_OPEN.get().is_some() || crate::LAUNCH_ATTACH.get().is_some() {
            self.restore_monitor_layout(&snapshot.layout);
            return false;
        }
        clear_snapshot();
        self.begin_restore_snapshot(snapshot)
    }

    /// Queue a `SessionSnapshot` for automatic bounded-concurrency restoration.
    pub(crate) fn begin_restore_snapshot(&self, mut snapshot: SessionSnapshot) -> bool {
        self.restore_monitor_layout(&snapshot.layout);
        if snapshot.slots.is_empty() {
            return false;
        }
        snapshot.slots.retain(|s| {
            if s.meta.draft_only && !s.draft_text.is_empty() {
                self.copy_recovery_draft(s.draft_text.clone());
            }
            !s.meta.draft_only
        });
        let focused_id = snapshot
            .focused_slot
            .clone()
            .filter(|id| snapshot.slots.iter().any(|s| s.id == *id))
            .or_else(|| snapshot.slots.first().map(|s| s.id.clone()));

        let mut ordered = Vec::with_capacity(snapshot.slots.len());
        for slot in &snapshot.slots {
            self.restore_slots.update(|map| {
                map.insert(
                    slot.id.clone(),
                    RestoreSlotState {
                        slot: slot.clone(),
                        status: RestoreSlotStatus::Restoring,
                    },
                );
            });
            self.open_tile(Target::RestoringSlot(slot.id.clone()), false);
        }
        if let Some(fid) = &focused_id {
            self.open_tile(Target::RestoringSlot(fid.clone()), false);
        }

        self.restore_card_layout(&snapshot);

        // Prioritize focused slot first so the active workspace becomes ready fastest.
        if let Some(fid) = &focused_id
            && let Some(slot) = snapshot.slots.iter().find(|s| &s.id == fid)
        {
            ordered.push(slot.clone());
        }
        for slot in snapshot.slots {
            if focused_id.as_deref() != Some(slot.id.as_str()) {
                ordered.push(slot);
            }
        }

        let store = *self;
        let clean_shutdown = snapshot.clean_shutdown;
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RESTORES));
        self.restoring_inflight
            .update(|count| *count += ordered.len());
        for slot in ordered {
            let is_focused = focused_id.as_deref() == Some(slot.id.as_str());
            let sem = Arc::clone(&semaphore);
            spawn_detached(async move {
                let permit = sem.acquire_owned().await;
                if permit.is_ok() {
                    store
                        .restore_one_slot(slot, is_focused, clean_shutdown)
                        .await;
                }
                store
                    .restoring_inflight
                    .update(|count| *count = count.saturating_sub(1));
                store.try_finalize_quit_snapshot();
                store.finish_shutdown();
            });
        }
        true
    }

    async fn restore_one_slot(&self, slot: RestoreSlot, _is_focused: bool, _clean_shutdown: bool) {
        if self.quitting.get_untracked() {
            return;
        }
        let slot_id = slot.id.clone();
        if !self
            .restore_slots
            .with_untracked(|m| m.contains_key(&slot_id))
        {
            return;
        }
        if !slot.meta.project_dir.is_dir() {
            self.mark_restore_failed(
                &slot_id,
                format!(
                    "Project directory no longer exists: {}",
                    slot.meta.project_dir.display()
                ),
                false,
            );
            return;
        }
        let message = match slot
            .meta
            .rollout_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(_) if slot.meta.session_scope.is_some() => {
                "Continue from the saved recording in a new Agent. Your draft will stay unsent."
                    .to_string()
            }
            _ if slot.draft_text.trim().is_empty() => "The original Agent is unavailable. Start fresh to continue in this project.".into(),
            _ => "The original Agent is unavailable. Copy your unsent draft to a new chat to keep working.".into(),
        };
        self.mark_restore_failed(&slot_id, message, true);
    }

    fn mark_restore_failed(&self, slot_id: &str, message: String, dir_exists: bool) {
        self.restore_slots.update(|map| {
            if let Some(entry) = map.get_mut(slot_id)
                && entry.status == RestoreSlotStatus::Restoring
            {
                entry.status = RestoreSlotStatus::Failed {
                    message,
                    dir_exists,
                };
            }
        });
    }

    pub(crate) fn dismiss_restore_slot(&self, slot_id: &str) {
        self.restore_slots.update(|map| {
            map.remove(slot_id);
        });
        self.dismiss_target(&Target::RestoringSlot(slot_id.to_string()));
    }

    pub(crate) fn finish_continuation(&self, id: &str, boot: &str, agent: &str) {
        let Some(slot) = self.restore_slots.with_untracked(|map| {
            map.get(id)
                .filter(|entry| entry.status != RestoreSlotStatus::Reconnected)
                .map(|entry| entry.slot.clone())
        }) else {
            return;
        };
        if !slot.draft_text.is_empty() {
            self.restore_draft(
                Target::Agent(boot.to_string(), agent.to_string()),
                slot.draft_text.clone(),
                vec![],
            );
        }
        if let Some(notice) = RestoreNotice::from_slot(&slot) {
            self.restore_notices.update(|map| {
                map.insert(boot.into(), notice);
            });
        }
        self.dismiss_restore_slot(id);
    }

    fn continue_saved(&self, id: &str) {
        let Some(entry) = self
            .restore_slots
            .with_untracked(|map| map.get(id).cloned())
        else {
            return;
        };
        let meta = entry.slot.meta;
        if let (Some(scope), Some(source)) = (meta.session_scope, meta.rollout_id) {
            self.launch_independent_in(
                meta.project_dir,
                Some(crate::client::ResumeSelection {
                    boot: None,
                    grants: meta.grant_ids,
                    request_id: String::new(),
                    scope,
                    source,
                    slot: Some(id.to_string()),
                }),
            );
        }
    }

    pub(crate) fn start_fresh_from_restore_slot(&self, slot_id: &str) {
        let entry = self
            .restore_slots
            .with_untracked(|map| map.get(slot_id).cloned());
        let Some(entry) = entry else { return };
        let dir = entry.slot.meta.project_dir.clone();
        let posture = Posture::from_wire(&entry.slot.meta.posture).unwrap_or(Posture::Governed);
        self.dismiss_restore_slot(slot_id);
        if dir.is_dir() {
            self.open_project(dir, LaunchMode::Fresh, posture);
        }
    }

    pub(crate) fn dismiss_restore_notice(&self, boot_id: &str) {
        self.restore_notices.update(|map| {
            map.remove(boot_id);
        });
    }
}

/// Quit / Stop Host confirmation modal with `Reopen workspaces on next launch` toggle.
pub(crate) fn confirm_quit_modal(store: Store) -> View {
    let toggle = view().child(when(
        move || store.stop_target.get().is_none(),
        move || reopen_toggle_row(store, true),
    ));
    crate::confirm_sheet_modal(
        store,
        ids::CONFIRM_QUIT,
        move || {
            if store.stop_target.get().is_some() {
                "Stop this host?"
            } else {
                "Quit Alan?"
            }
        },
        move || store.stop_summary(),
        Some(toggle),
        ("Keep Running", move || store.cancel_shutdown()),
        (
            move || {
                if store.stop_target.get().is_some() {
                    "Stop host"
                } else {
                    "Stop & Quit"
                }
            },
            move || store.confirm_shutdown(),
        ),
    )
}

/// Checkbox/toggle row for `Reopen workspaces on next launch`.
/// Reused in both the Quit confirmation modal and Settings -> General.
pub(crate) fn reopen_toggle_row(store: Store, compact: bool) -> View {
    let toggle = move || {
        let next = !store.reopen_on_launch.get_untracked();
        store.set_reopen_on_launch(next);
    };
    let check_box = view()
        .w(px(16.0))
        .h(px(16.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(move || {
            if store.reopen_on_launch.get() {
                ink::accent()
            } else {
                ink::line_strong()
            }
        })
        .bg(move || {
            if store.reopen_on_launch.get() {
                ink::accent()
            } else {
                ink::well()
            }
        })
        .flex()
        .items_center()
        .justify_center()
        .child(
            text(move || {
                if store.reopen_on_launch.get() {
                    "✓"
                } else {
                    ""
                }
            })
            .text_size(px(11.0))
            .text_color(ink::card),
        );
    if compact {
        row()
            .gap(px(8.0))
            .items_center()
            .cursor_pointer()
            .on_press(toggle)
            .child(check_box)
            .child(body(
                "Reopen workspace views or recovery cards on next launch",
            ))
    } else {
        button_sized(
            move || {
                if store.reopen_on_launch.get() {
                    "Enabled"
                } else {
                    "Off"
                }
            },
            Tone::Quiet,
            BtnSize::Sm,
            toggle,
        )
    }
}

/// Inline tile view rendered while a saved workspace is resuming or if resume failed.
pub(crate) fn render_restoring_tile(store: Store, slot_id: String) -> View {
    let sid_is_failed = slot_id.clone();
    let sid_is_restoring = slot_id.clone();
    let sid_r = slot_id.clone();
    let sid_f = slot_id;
    view()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .child(when(
            move || {
                store.restore_slots.with(|m| {
                    matches!(
                        m.get(&sid_is_restoring).map(|e| &e.status),
                        Some(RestoreSlotStatus::Restoring)
                    )
                })
            },
            move || {
                let sid = sid_r.clone();
                let label = store
                    .restore_slots
                    .with_untracked(|m| {
                        m.get(&sid).map(|e| project_label(&e.slot.meta.project_dir))
                    })
                    .unwrap_or_else(|| "Workspace".into());
                let path_text = store
                    .restore_slots
                    .with_untracked(|m| {
                        m.get(&sid)
                            .map(|e| e.slot.meta.project_dir.display().to_string())
                    })
                    .unwrap_or_default();
                card()
                    .w_full()
                    .max_w(px(420.0))
                    .p(px(20.0))
                    .gap(px(12.0))
                    .child(title(format!("Restoring {label}…")))
                    .child(mono_small(path_text).truncate())
                    .child(small(
                        "Checking the previous workspace. Nothing is sent automatically.",
                    ))
                    .child(
                        row()
                            .justify_end()
                            .child(button("Cancel", Tone::Quiet, move || {
                                store.request_dismiss_slot(&sid, false);
                            })),
                    )
            },
        ))
        .child(when(
            move || {
                store.restore_slots.with(|m| {
                    matches!(
                        m.get(&sid_is_failed).map(|e| &e.status),
                        Some(RestoreSlotStatus::Failed { .. })
                    )
                })
            },
            move || {
                let sid = sid_f.clone();
                let (label, path_text, message, dir_exists, resumable, draft) = store
                    .restore_slots
                    .with_untracked(|m| {
                        m.get(&sid).map(|e| match &e.status {
                            RestoreSlotStatus::Failed {
                                message,
                                dir_exists,
                            } => (
                                project_label(&e.slot.meta.project_dir),
                                e.slot.meta.project_dir.display().to_string(),
                                message.clone(),
                                *dir_exists,
                                *dir_exists
                                    && e.slot.meta.session_scope.is_some()
                                    && e.slot.meta.rollout_id.is_some(),
                                e.slot.draft_text.clone(),
                            ),
                            _ => Default::default(),
                        })
                    })
                    .unwrap_or_default();
                let sid_resume = sid.clone();
                let sid_fresh = sid.clone();
                let sid_dismiss = sid;
                let mut actions = row().flex_wrap().gap(px(8.0)).justify_end();
                let mut tone = Tone::Primary;
                if resumable {
                    actions = actions.child(button("Continue", tone, move || {
                        store.continue_saved(&sid_resume)
                    }));
                    tone = Tone::Plain;
                }
                if !draft.trim().is_empty() {
                    actions = actions.child(button("Copy to draft", tone, move || {
                        store.copy_recovery_draft(draft.clone())
                    }));
                    tone = Tone::Quiet;
                }
                if dir_exists {
                    actions = actions.child(button("Start Fresh", tone, move || {
                        store.request_dismiss_slot(&sid_fresh, true);
                    }));
                }
                actions = actions.child(button("Dismiss", Tone::Quiet, move || {
                    store.request_dismiss_slot(&sid_dismiss, false);
                }));
                card()
                    .w_full()
                    .max_w(px(420.0))
                    .p(px(20.0))
                    .gap(px(12.0))
                    .child(title(if resumable {
                        format!("Resume {label}?")
                    } else {
                        format!("Could not restore {label}")
                    }))
                    .child(mono_small(path_text).truncate())
                    .child(body(message))
                    .child(actions)
            },
        ))
}

/// Dismissible inline banner on resumed tiles that were interrupted or unverified on quit.
pub(crate) fn render_restore_notice(store: Store, boot_id: String) -> View {
    let key_check = boot_id.clone();
    let key_body = boot_id.clone();
    let key_close = boot_id;
    view().child(when(
        move || store.restore_notices.with(|m| m.contains_key(&key_check)),
        move || {
            let kb = key_body.clone();
            let kc = key_close.clone();
            row()
                .px(px(14.0))
                .py(px(8.0))
                .gap(px(10.0))
                .items_center()
                .bg(ink::well)
                .border_b_1()
                .border_color(ink::line)
                .child(
                    small(move || {
                        store
                            .restore_notices
                            .with(|m| m.get(&kb).map(|n| n.message()).unwrap_or(""))
                    })
                    .flex_1(),
                )
                .child(button_sized(
                    "Dismiss",
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || {
                        store.dismiss_restore_notice(&kc);
                    },
                ))
        },
    ))
}

#[cfg(test)]
#[path = "session_restore_tests.rs"]
mod tests;
