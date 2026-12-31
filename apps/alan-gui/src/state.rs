//! UI-thread store: discardable view state plus the latest owner projections.
//! Signals live on the engine thread; the worker reaches them only through
//! [`Update`] messages applied here.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nsh_core::prelude::*;
use nsh_ui_sdk::AgentChoice;

use crate::cli_bridge::{
    ProjectRecordDto, RoutingOverview, SavedGrantDto, canonical_grant_id_for_path,
    save_host_grant_sync,
};
use crate::client::Snapshot;
use crate::discovery::{Candidate, attach_command, discover, search_roots};
use crate::host_runner::{LaunchMode, ManagedHost, Posture, ReifiedMount};
pub use crate::model::MountChip;
use crate::model::{Activity, PendingRequest, parse_submission_intent, turns_to_rollback_to_frame};
use crate::worker::{Bridge, Control, Intent, Key, Update};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmedSubmitTarget {
    Instance { instance_key: String, agent: String },
    Project { project_key: String },
}

mod choices;
mod first_turn;

pub use choices::{SettingsTab, StageTab, TapeFilter, ThemeMode, parse_theme_mode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Attaching,
    Live,
    Lost(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub candidate: Candidate,
    pub agent: Option<String>,
    pub focus_epoch: u64,
    pub snapshot_epoch: u64,
    pub link: Link,
    pub snap: Snapshot,
    /// Assistant text streamed since the last Tape commit.
    pub live: String,
    pub output_watermark: u64,
    pub writes: Vec<crate::submissions::InputWrite>,
    pub managed: bool,
    pub ephemeral: bool,
    pub project_name: Option<String>,
    pub project_dir: Option<PathBuf>,
    pub posture: String,
}

impl Instance {
    pub fn key(&self) -> &str {
        &self.candidate.status.boot_id
    }

    pub fn is_tty(&self) -> bool {
        !self.managed
    }

    pub fn is_scratchpad(&self) -> bool {
        self.ephemeral && self.project_dir.is_none()
    }

    pub fn label(&self) -> String {
        self.project_name
            .clone()
            .unwrap_or_else(|| format!("alan · {}", self.candidate.short_id()))
    }

    pub fn agent_path(&self) -> String {
        self.agent.clone().unwrap_or_else(|| "/agent/root".into())
    }

    pub fn pid_badge(&self) -> Option<String> {
        let path = self.agent_path();
        let pid = path.rsplit('/').next().unwrap_or(&path);
        (!self.snap.root_agent.is_empty() && path != self.snap.root_agent)
            .then(|| format!("#{pid}"))
    }

    /// Returning to A before B responds must not reactivate A's old controls.
    pub fn snap_current(&self) -> bool {
        self.snapshot_epoch == self.focus_epoch
            && !self.snap.agent.is_empty()
            && self.snap.agent == self.agent_path()
    }

    fn change_focus(&mut self, agent: Option<String>) -> u64 {
        self.focus_epoch += 1;
        self.agent = agent;
        self.live.clear();
        self.output_watermark = 0;
        self.focus_epoch
    }

    pub fn begin_reattach(&mut self) -> u64 {
        // Keyboard focus cannot invalidate evidence owned by this Host.
        self.snap.observed = None;
        self.snap.peers_observed = None;
        self.change_focus(None)
    }

    pub fn select_agent(&mut self, agent: String) -> Option<u64> {
        (self.agent.as_ref() != Some(&agent)).then(|| self.change_focus(Some(agent)))
    }

    pub fn apply_attaching(&mut self, epoch: u64) {
        if epoch == self.focus_epoch {
            self.link = Link::Attaching;
            self.agent = None;
            self.live.clear();
            self.output_watermark = 0;
        }
    }

    pub fn apply_live(&mut self, agent: String, epoch: u64) -> bool {
        if epoch != self.focus_epoch {
            return false;
        }
        self.link = Link::Live;
        self.agent = Some(agent);
        true
    }

    pub fn apply_snapshot(&mut self, mut snap: Snapshot, epoch: u64) -> bool {
        if epoch != self.focus_epoch {
            return false;
        }
        if let Some(wanted) = self.agent.as_deref()
            && !snap.agent.is_empty()
            && snap.agent != wanted
        {
            return false;
        }
        let agent_changed = self.snapshot_epoch != epoch || snap.agent != self.snap.agent;
        self.snapshot_epoch = epoch;
        let cleared_live = agent_changed
            || snap.messages != self.snap.messages
            || snap.activity != Activity::Running;
        if cleared_live {
            self.live.clear();
            self.output_watermark = if agent_changed {
                snap.output_offset
            } else {
                self.output_watermark.max(snap.output_offset)
            };
        }
        snap.retain_host_details(&mut self.snap);
        crate::submissions::reconcile(&mut self.writes, &snap);
        self.snap = snap;
        cleared_live
    }

    pub fn apply_output(&mut self, agent: &str, text: &str, end_offset: u64, epoch: u64) {
        if epoch == self.focus_epoch
            && self.snap_current()
            && self.snap.agent == agent
            && end_offset > self.output_watermark
        {
            self.live.push_str(text);
            self.output_watermark = end_offset;
        }
    }

    pub fn state_text(&self) -> String {
        match &self.link {
            Link::Attaching => "attaching".into(),
            Link::Lost(_) => "disconnected".into(),
            Link::Live if !self.snap_current() => "switching".into(),
            Link::Live if self.snap.child_issue == Some(crate::client::ChildIssue::Exited) => {
                "exited".into()
            }
            Link::Live if self.snap.child_issue.is_some() => "unavailable".into(),
            Link::Live
                if self.snap.observed.is_some() && !crate::activity::fresh(self.snap.observed) =>
            {
                "unknown".into()
            }
            Link::Live if !self.snap.requests.is_empty() => "needs you".into(),
            Link::Live => self.snap.activity.label().into(),
        }
    }

    pub fn attach_command(&self) -> Option<String> {
        if self.link != Link::Live || !self.snap_current() || self.snap.child_issue.is_some() {
            return None;
        }
        let agent = &self.snap.agent;
        let pid = agent.strip_prefix("/agent/")?.parse::<u64>().ok()?;
        if pid == 0
            || !self
                .snap
                .processes
                .iter()
                .any(|p| p.pid == pid && p.agent_path == *agent && p.status != "exited")
        {
            return None;
        }
        Some(attach_command(
            &self.candidate.runtime_dir,
            agent,
            self.key(),
        ))
    }
}

/// One pending decision with enough identity to route the answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Attention {
    pub key: Key,
    pub agent: String,
    pub instance_label: String,
    pub source: String,
    pub request: PendingRequest,
}

impl Attention {
    pub fn identity(&self) -> String {
        format!("{}:{}", self.key, self.source)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ProjectAction {
    Select,
    NewInstance,
    Draft(u64),
}

static NEXT_CONFIRM_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Payload for the unified secondary confirmation modal (`ids::CONFIRM_ACTION`).
#[derive(Clone)]
pub struct ConfirmAction {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub on_confirm: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl PartialEq for ConfirmAction {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.title == other.title
            && self.message == other.message
            && self.confirm_label == other.confirm_label
            && std::sync::Arc::ptr_eq(&self.on_confirm, &other.on_confirm)
    }
}

impl Instance {
    fn attaching(
        candidate: Candidate,
        managed: bool,
        ephemeral: bool,
        project_name: Option<String>,
        project_dir: Option<PathBuf>,
        posture: String,
    ) -> Self {
        Self {
            candidate,
            agent: None,
            focus_epoch: 0,
            snapshot_epoch: 0,
            link: Link::Attaching,
            snap: Snapshot::default(),
            live: String::new(),
            output_watermark: 0,
            writes: Vec::new(),
            managed,
            ephemeral,
            project_name,
            project_dir,
            posture,
        }
    }
}

pub(crate) fn spawn_detached(fut: impl std::future::Future<Output = ()> + 'static) {
    Owner::detached().run(move || {
        drop(spawn(fut));
    });
}

#[derive(Clone, Copy)]
pub struct Store {
    pub(crate) desktop: crate::desktop::Desktop,
    pub candidates: Signal<Vec<Candidate>>,
    pub instances: Signal<Vec<Instance>>,
    /// Decoupled per-instance streaming output so token chunks do not wake `instances` subscribers.
    pub live_output: Signal<HashMap<Key, String>>,
    live_watermarks: Stored<HashMap<Key, u64>>,
    pub focus: Signal<Option<Key>>,
    pub(crate) draft: crate::desktop::DraftField<String>,
    pub answer_draft: Signal<String>,
    pub palette_open: Signal<bool>,
    pub(crate) choosing_boot: Signal<Option<PathBuf>>,
    pub palette_query: Signal<String>,
    pub(crate) mount_chips: crate::desktop::DraftField<Vec<MountChip>>,
    pub(crate) composer_chips: Signal<crate::canvas::ComposerChips>,
    pub(crate) prompt_history: Stored<crate::canvas::PromptHistory>,
    pub mount_picker_open: Signal<bool>,
    pub mount_picker_query: Signal<String>,
    pub recent_mount_grants: Signal<Vec<String>>,
    pub saved_grants: Signal<Vec<SavedGrantDto>>,
    pub(crate) yield_selection: Signal<Option<Attention>>,
    pub(crate) recovered: Signal<Vec<crate::submissions::recovery::Recovered>>,
    pub(crate) answered: Signal<Vec<crate::submissions::ReplyKey>>,
    pub yield_inspect_open: Signal<bool>,
    pub(crate) receipts: Signal<Vec<crate::submissions::ChildReceipt>>,
    pub toast: Signal<Option<(String, bool)>>,
    pub viewport_notice: Signal<Option<String>>,
    /// Request evidence currently open in a decision panel.
    pub details_open: Signal<Option<String>>,
    /// Appearance preference (`System` follows macOS).
    pub theme: Signal<ThemeMode>,
    pub window_width: Signal<f32>,
    pub window_height: Signal<f32>,
    /// Launch options sheet for a picked folder: (dir, mode, posture).
    pub open_prompt: Signal<Option<(PathBuf, LaunchMode, Posture)>>,
    /// Quit confirmation modal when managed projects are actively running.
    pub confirm_quit: Signal<bool>,
    /// Unified secondary confirmation modal for destructive actions.
    pub confirm_action: Signal<Option<ConfirmAction>>,
    pub(crate) stop_target: Signal<Option<Key>>,
    pub(crate) quitting: Signal<bool>,
    pub(crate) stopping: Signal<usize>,
    pub(crate) stop_failures: Signal<Vec<String>>,
    pub(crate) mounting: Signal<HashSet<Key>>,
    pub stage_tab: Signal<StageTab>,
    pub tape_filter: Signal<TapeFilter>,
    pub(crate) reading: crate::tape_view::Navigation,
    pub viewport_tape_frame: Signal<Option<usize>>,
    /// Persistent bound projects from `alan project list`.
    pub projects: Signal<Vec<ProjectRecordDto>>,
    /// Currently selected `project_key` (persists across idle projects).
    pub selected_project: Signal<Option<String>>,
    /// Saved last project key loaded on startup so valid projects restore cleanly.
    pub last_saved_project: Signal<Option<String>>,
    /// Workflow inbox digests for the currently selected project.
    pub(crate) project_inbox: Signal<crate::store_cli::Inbox>,
    /// Inline `+ New Workstream` form disclosure inside the Project Bay.
    pub workstream_form_open: Signal<bool>,
    /// Inline `+ New Workstream` name draft.
    pub workstream_name: Signal<String>,
    /// Inline `+ New Workstream` scope hint.
    pub workstream_scope: Signal<String>,
    /// Inline `+ New Workstream` persistence ("persistent" | "ephemeral").
    pub workstream_persistence: Signal<&'static str>,
    /// Inline `+ New Workstream` write mode ("read-only" | "shared-queue" | "worktree").
    pub workstream_write_mode: Signal<&'static str>,
    /// Live `alan ns reify` Finder mount paths keyed by instance boot_id.
    pub mounted_paths: Signal<HashMap<Key, PathBuf>>,
    /// Dedicated Settings Hub (`⌘,`).
    pub settings_open: Signal<bool>,
    pub settings_tab: Signal<SettingsTab>,
    /// First-class Quartermaster Desktop Tile (`/mnt/package`).
    pub quartermaster_open: Signal<bool>,
    pub quartermaster: Signal<crate::quartermaster::QuartermasterState>,
    /// First-class Memory Desktop Tile (`/mnt/mem`).
    pub memory_open: Signal<bool>,
    pub memory: Signal<crate::memory::MemoryState>,
    pub routing: Signal<Option<RoutingOverview>>,
    /// Lazily fetched once-per-day Morning Brief payloads keyed by Memory Domain label,
    /// paired with the local calendar date (`YYYY-MM-DD`) on which they were fetched.
    pub memory_briefs: Signal<HashMap<String, (String, crate::store_cli::MemoryBriefReport)>>,
    /// Domains whose Morning Brief card was presented/acknowledged on a given local date (`YYYY-MM-DD`).
    pub(crate) memory_briefs_presented: Stored<HashMap<String, String>>,
    pub cli_busy: Signal<bool>,
    pub update: Signal<crate::update::UpdateState>,
    pub(crate) idle_update_timer: Stored<(u64, bool)>,
    pub default_mode: Signal<LaunchMode>,
    pub default_posture: Signal<Posture>,
    pub queue_on_return: Signal<bool>,
    pub reopen_on_launch: Signal<bool>,
    pub(crate) restore_slots: Signal<HashMap<String, crate::session_restore::RestoreSlotState>>,
    pub(crate) restoring_inflight: Signal<usize>,
    pub(crate) restore_notices: Signal<HashMap<Key, crate::session_restore::RestoreNotice>>,
    pub(crate) quit_snapshot_slots: Stored<crate::session_restore::QuitSnapshotTracker>,
    pub custom_endpoint_form_open: Signal<bool>,
    pub remote: Signal<crate::remote::RemoteState>,
    pub companion: Signal<crate::companion::CompanionState>,
    pub workstation: Signal<crate::workstation::WorkstationState>,
    pub browser: Signal<crate::browser::BrowserViewportState>,
    pub browser_drafts: Signal<crate::browser::BrowserDrafts>,
    bridge: Stored<Option<Bridge>>,
    pub(crate) canonical_host: Stored<Option<ManagedHost>>,
    pub(crate) remote_proxies: Stored<HashMap<Key, crate::remote::RemoteProxy>>,
    pub(crate) companion_runtime: Stored<crate::companion::CompanionRuntimeHandles>,
    pub(crate) workstation_runtime: Stored<crate::workstation::WorkstationRuntimeHandles>,
    pub(crate) scoped_workstreams: Stored<Vec<ScopedWorkstream>>,
    pub(crate) ephemeral_scoped_agents: Stored<Vec<(Key, String)>>,
    pub(crate) reified_mounts: Stored<HashMap<Key, ReifiedMount>>,
    // Only the callback owning this launch can promote its prompts to a boot.
    pending_start_prompts: Stored<HashMap<PathBuf, Vec<PendingStartPrompt>>>,
    awaiting_root: Stored<HashMap<Key, BoundPrompts>>,
    pub(crate) waking_projects: Signal<HashSet<PathBuf>>,
    scan_gen: Stored<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    last_composer_typing: Stored<Option<std::time::Instant>>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        let desktop = crate::desktop::Desktop::new();
        Self {
            desktop,
            candidates: signal(Vec::new()),
            instances: signal(Vec::new()),
            live_output: signal(HashMap::new()),
            live_watermarks: stored(HashMap::new()),
            focus: signal(None),
            draft: desktop.text(),
            answer_draft: signal(String::new()),
            palette_open: signal(false),
            choosing_boot: signal(None),
            palette_query: signal(String::new()),
            mount_chips: desktop.mounts(),
            composer_chips: signal(crate::canvas::ComposerChips::default()),
            prompt_history: stored(crate::canvas::PromptHistory::default()),
            mount_picker_open: signal(false),
            mount_picker_query: signal(String::new()),
            recent_mount_grants: signal(Vec::new()),
            saved_grants: signal(Vec::new()),
            yield_selection: signal(None),
            answered: signal(Vec::new()),
            recovered: signal(Vec::new()),
            yield_inspect_open: signal(false),
            receipts: signal(Vec::new()),
            toast: signal(None),
            viewport_notice: signal(None),
            details_open: signal(None),
            theme: signal(ThemeMode::System),
            window_width: signal(1280.0),
            window_height: signal(800.0),
            open_prompt: signal(None),
            confirm_quit: signal(false),
            confirm_action: signal(None),
            stop_target: signal(None),
            quitting: signal(false),
            stopping: signal(0),
            stop_failures: signal(Vec::new()),
            mounting: signal(HashSet::new()),
            stage_tab: signal(StageTab::Conversation),
            tape_filter: signal(TapeFilter::All),
            reading: crate::tape_view::Navigation::new(),
            viewport_tape_frame: signal(None),
            projects: signal(Vec::new()),
            selected_project: signal(None),
            last_saved_project: signal(None),
            project_inbox: signal(crate::store_cli::Inbox::Unavailable),
            workstream_form_open: signal(false),
            workstream_name: signal(String::new()),
            workstream_scope: signal(String::new()),
            workstream_persistence: signal("persistent"),
            workstream_write_mode: signal("read-only"),
            mounted_paths: signal(HashMap::new()),
            settings_open: signal(false),
            settings_tab: signal(SettingsTab::General),
            quartermaster_open: signal(false),
            quartermaster: signal(crate::quartermaster::QuartermasterState::default()),
            memory_open: signal(false),
            memory: signal(crate::memory::MemoryState::default()),
            routing: signal(None),
            memory_briefs: signal(HashMap::new()),
            memory_briefs_presented: stored(HashMap::new()),
            cli_busy: signal(false),
            update: signal(crate::update::UpdateState::default()),
            idle_update_timer: stored((0, false)),
            default_mode: signal(LaunchMode::default()),
            default_posture: signal(Posture::Governed),
            queue_on_return: signal(false),
            reopen_on_launch: signal(false),
            restore_slots: signal(HashMap::new()),
            restoring_inflight: signal(0),
            restore_notices: signal(HashMap::new()),
            quit_snapshot_slots: stored(crate::session_restore::QuitSnapshotTracker::default()),
            custom_endpoint_form_open: signal(false),
            remote: signal(crate::remote::RemoteState::default()),
            companion: signal(crate::companion::CompanionState::default()),
            workstation: signal(crate::workstation::WorkstationState::default()),
            browser: signal(crate::browser::BrowserViewportState::default()),
            browser_drafts: signal(crate::browser::BrowserDrafts::default()),
            bridge: stored(None),
            canonical_host: stored(None),
            remote_proxies: stored(HashMap::new()),
            companion_runtime: stored(crate::companion::CompanionRuntimeHandles::default()),
            workstation_runtime: stored(crate::workstation::WorkstationRuntimeHandles::default()),
            scoped_workstreams: stored(Vec::new()),
            ephemeral_scoped_agents: stored(Vec::new()),
            reified_mounts: stored(HashMap::new()),
            pending_start_prompts: stored(HashMap::new()),
            awaiting_root: stored(HashMap::new()),
            waking_projects: signal(HashSet::new()),
            scan_gen: stored(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0))),
            last_composer_typing: stored(None),
        }
    }

    pub(crate) const COMPOSER_TYPING_GUARD_MS: u128 = 1_000;

    /// Records composer typing activity without writing any reactive signal.
    pub(crate) fn mark_composer_typing(&self) {
        self.last_composer_typing.with(|ts| {
            *ts = Some(std::time::Instant::now());
        });
    }

    /// True within 1,000ms of the most recent composer keystroke (typing guard for approvals).
    pub(crate) fn composer_typing_guarded(&self) -> bool {
        self.last_composer_typing.with(|ts| {
            ts.is_some_and(|at| at.elapsed().as_millis() < Self::COMPOSER_TYPING_GUARD_MS)
        })
    }

    #[cfg(test)]
    pub(crate) fn set_composer_typing_instant(&self, at: Option<std::time::Instant>) {
        self.last_composer_typing.with(|ts| *ts = at);
    }

    /// Start the aP worker and pump its updates on the engine thread. Detached
    /// from any view owner so re-renders never cancel the stream.
    pub fn start(self) {
        let (bridge, mut updates) = Bridge::start();
        self.bridge.replace(Some(bridge));
        spawn_detached(async move {
            let mut pending = Vec::new();
            while let Some(first) = updates.recv().await {
                pending.push(first);
                while let Ok(next) = updates.try_recv() {
                    pending.push(next);
                }
                self.apply_batch(std::mem::take(&mut pending));
            }
        });
        self.scan_with_feedback(false);
        self.start_placement_bootstrap();
        self.refresh_projects();
        self.refresh_host_grants();
        self.refresh_routing();
        let restored = self.restore_saved_session();
        if !restored
            && crate::LAUNCH_OPEN.get().is_none()
            && crate::LAUNCH_ATTACH.get().is_none()
            && crate::LAUNCH_SETTINGS.get().is_none()
            && self.last_saved_project.get_untracked().is_none()
        {
            if crate::prefs::prefs_path().is_some_and(|p| !p.exists()) {
                self.open_tile(crate::desktop::Target::Welcome, false);
                self.persist_prefs();
            } else {
                self.new_view();
            }
        }
    }

    pub(crate) fn start_placement_bootstrap(&self) {
        let local_vm = self
            .workstation
            .with_untracked(|w| w.placement == crate::workstation::WorkstationPlacement::LocalVm);
        if local_vm {
            self.refresh_workstation_status();
        } else if crate::LAUNCH_ATTACH.get().is_none() {
            self.attach_canonical_if_live();
        }
    }

    pub(crate) fn has_queued_start_prompts(&self) -> bool {
        self.pending_start_prompts.with(|m| !m.is_empty())
            || self.awaiting_root.with(|m| !m.is_empty())
    }

    pub fn persist_prefs(&self) {
        let selected = self.selected_project.get_untracked();
        self.last_saved_project.set(selected.clone());
        let update_policy = self
            .update
            .with_untracked(|st| st.policy.as_str().to_string());
        let (companion_idle_timeout_secs, companion_allowlisted_apps) = self
            .companion
            .with_untracked(|c| (Some(c.idle_timeout_secs), c.allowlisted_app_ids()));
        let (workstation_placement, workstation_name) = self.workstation.with_untracked(|w| {
            (
                Some(w.placement.to_wire().to_string()),
                Some(w.workstation_name.clone()),
            )
        });
        crate::prefs::save(&crate::prefs::GuiPrefs {
            last_project_key: selected,
            look: untracked(|| self.desktop.look()),
            theme: Some(self.theme.get_untracked().to_wire().to_string()),
            default_mode: Some(self.default_mode.get_untracked().to_wire().to_string()),
            default_posture: Some(self.default_posture.get_untracked().to_wire().to_string()),
            queue_on_return: self.queue_on_return.get_untracked(),
            reopen_on_launch: self.reopen_on_launch.get_untracked(),
            update_policy: Some(update_policy),
            companion_idle_timeout_secs,
            companion_allowlisted_apps,
            workstation_placement,
            workstation_name,
        });
    }

    /// Cycles `System → Light → Dark` and persists the choice.
    pub fn cycle_theme(&self) {
        self.set_theme(self.theme.get_untracked().next());
    }

    pub fn set_theme(&self, mode: ThemeMode) {
        self.theme.set(mode);
        self.desktop.apply_look(|look| look.klein = false);
        self.persist_prefs();
    }

    pub(crate) fn send(&self, intent: Intent) {
        if self.quitting.get_untracked() && !matches!(intent, Intent::Detach(_)) {
            return;
        }
        self.bridge.with(|bridge| {
            if let Some(bridge) = bridge {
                bridge.send(intent);
            }
        });
    }

    /// List running instances; listing never attaches.
    pub fn scan(&self) {
        self.scan_with_feedback(true);
    }

    pub(crate) fn scan_with_feedback(&self, notify: bool) {
        self.scan_with_discover(notify, || discover(&search_roots()));
    }

    pub(crate) fn scan_with_discover<F>(&self, notify: bool, discover_fn: F)
    where
        F: FnOnce() -> Vec<Candidate> + Send + 'static,
    {
        let store = *self;
        let scan_gen = self.scan_gen.with(|g| std::sync::Arc::clone(g));
        let generation = scan_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        spawn_detached(async move {
            let Ok(discovered) = blocking(discover_fn).await else {
                return;
            };
            if scan_gen.load(std::sync::atomic::Ordering::SeqCst) != generation {
                return;
            }
            let Some(instances) = untracked(|| store.instances.try_get()) else {
                return;
            };
            let attached: HashSet<String> =
                instances.into_iter().map(|i| i.key().to_string()).collect();
            let found = discovered
                .into_iter()
                .filter(|c| !attached.contains(&c.status.boot_id))
                .collect::<Vec<_>>();
            let count = found.len();
            if !store.candidates.try_set(found) {
                return;
            }
            if notify {
                let note = match count {
                    0 => "No other running alan found".to_string(),
                    1 => "1 running alan available".to_string(),
                    n => format!("{n} running alan available"),
                };
                let _ = store.toast.try_set(Some((note, true)));
            }
        });
    }

    pub(crate) fn open_palette(&self) {
        self.desktop.menu.set(None);
        self.desktop.scope_open.set(false);
        self.mount_picker_open.set(false);
        if self.choosing_boot.get_untracked().is_some() {
            self.choosing_boot.set(None);
        }
        self.palette_open.set(true);
        self.scan_with_feedback(false);
    }

    pub(crate) fn close_palette(&self) {
        self.desktop.editing_method.set(false);
        self.desktop.method_from.set(None);
        self.palette_open.set(false);
        self.palette_query.set(String::new());
        if self.choosing_boot.get_untracked().is_some() {
            self.choosing_boot.set(None);
        }
    }

    pub(crate) fn quick(&self, query: &str) {
        self.desktop.menu.set(None);
        self.desktop.scope_open.set(false);
        self.mount_picker_open.set(false);
        if self.choosing_boot.get_untracked().is_some() {
            self.choosing_boot.set(None);
        }
        self.palette_query.set(query.into());
        self.palette_open.set(true);
        self.scan_with_feedback(false);
    }

    pub(crate) fn delegate(&self) {
        self.desktop.menu.set(None);
        self.desktop.scope_open.set(false);
        self.desktop.resuming.set(None);
        self.desktop.delegation.set(true);
    }

    pub fn attach(&self, candidate: Candidate) {
        self.attach_candidate(candidate, true);
    }

    pub(crate) fn attach_candidate(&self, candidate: Candidate, focus: bool) {
        let key = candidate.status.boot_id.clone();
        self.candidates
            .update(|list| list.retain(|c| c.status.boot_id != key));
        let mut attach_epoch = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                if matches!(existing.link, Link::Lost(_)) {
                    attach_epoch = Some(existing.begin_reattach());
                }
            } else {
                list.push(Instance::attaching(
                    candidate.clone(),
                    false,
                    false,
                    None,
                    None,
                    String::new(),
                ));
                attach_epoch = Some(0);
            }
        });
        if attach_epoch.is_some() {
            self.clear_live_for(&key, Some(0));
        }
        if focus {
            self.select_instance(&key);
        }
        if let Some(epoch) = attach_epoch {
            self.send(Intent::Attach { candidate, epoch });
        }
    }

    /// Explicitly bind `project_dir` and enter its focused launchpad without a blocking modal.
    ///
    /// Always restores the explicit System Store binding first, then reuses any existing live
    /// instance for that directory instead of returning early without a binding.
    pub fn bind_and_select_project(&self, project_dir: PathBuf) {
        self.bind_project_for(project_dir, ProjectAction::Select);
    }

    pub(crate) fn bind_project_for(&self, dir: PathBuf, action: ProjectAction) {
        let store = *self;
        self.settings_open.set(false);
        self.stage_tab.set(StageTab::Conversation);
        spawn_detached(async move {
            let res = blocking(move || crate::cli_bridge::bind_project_sync(&dir, None)).await;
            match res {
                Ok(Ok(record)) => {
                    let name = record.display_name();
                    let pk = record.project_key.clone();
                    let root = record.canonical_root_path.clone();
                    store.projects.update(|list| {
                        upsert_bound_project_in(list, record);
                    });
                    if let ProjectAction::Draft(id) = action {
                        store.set_draft_project(id, pk);
                        return;
                    }
                    if matches!(action, ProjectAction::NewInstance) {
                        store.launch_independent_in(root, None);
                        store.refresh_projects();
                        return;
                    }
                    store.select_project(&pk);
                    store.refresh_projects();
                    store.toast.set(Some((format!("Opened {name}"), true)));
                }
                Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                Err(err) => store.toast.set(Some((format!("{err}"), false))),
            }
        });
    }

    /// Remove a bound project from the System Store without deleting workspace files.
    pub fn request_unbind(&self) {
        let Some(p) = self.focused_project() else {
            return;
        };
        let display_name = p.display_name();
        let store = *self;
        self.request_confirm(
            format!("Unbind {display_name}?"),
            "This removes the project binding from Alan. Files on disk are untouched.",
            "Unbind project",
            move || store.unbind_project(p.project_key.clone(), display_name.clone()),
        );
    }

    fn unbind_project(&self, project_key: String, display_name: String) {
        let store = *self;
        spawn_detached(async move {
            let pk = project_key.clone();
            let res = blocking(move || crate::cli_bridge::unbind_project_sync(&pk)).await;
            match res {
                Ok(Ok(())) => {
                    let removed_dir = store.projects.with_untracked(|list| {
                        list.iter()
                            .find(|p| p.project_key == project_key)
                            .map(|p| p.canonical_root_path.clone())
                    });
                    store
                        .projects
                        .update(|list| list.retain(|p| p.project_key != project_key));
                    if store.selected_project.get_untracked().as_deref()
                        == Some(project_key.as_str())
                    {
                        store.selected_project.set(None);
                        store
                            .project_inbox
                            .set(crate::store_cli::Inbox::Unavailable);
                        if let Some(dir) = removed_dir
                            && store
                                .with_focused_untracked(|i| {
                                    i.project_dir.as_deref().is_some_and(|d| same_dir(d, &dir))
                                })
                                .unwrap_or(false)
                        {
                            store.focus.set(None);
                        }
                    }
                    store.persist_prefs();
                    store
                        .toast
                        .set(Some((format!("Removed {display_name}"), true)));
                }
                Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                Err(err) => store.toast.set(Some((format!("{err}"), false))),
            }
        });
    }
}

mod actions;
mod canonical;
mod helpers;
mod lifecycle;
pub(crate) use helpers::ScopedWorkstream;
use helpers::*;
pub use helpers::{collect_attention, compact_path, preview, primary_instance_for_dir, same_dir};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod async_scan_tests {
    use super::*;
    use nsh_ui_sdk::AgentCoreHarness;
    use std::sync::{Arc, Barrier};

    fn fake_candidate(boot_id: &str) -> Candidate {
        Candidate {
            runtime_dir: PathBuf::from(format!("/tmp/alan-{boot_id}")),
            status: crate::discovery::HostStatus {
                version: 1,
                local_attachment_protocol_version: 4,
                boot_id: boot_id.into(),
                pid: 4242,
                owner_kind: "cli".into(),
                readiness: "ready".into(),
                socket: PathBuf::from("namespace.ap.sock"),
            },
        }
    }

    #[test]
    fn late_host_attach_preserves_focus_and_reuses_the_same_connection() {
        let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.attach_live_host(false, || Err(crate::discovery::Rejection::Missing));
            assert!(store.instances.with_untracked(Vec::is_empty));
            store.attach(fake_candidate("active"));
            store.open_tile(crate::desktop::Target::Namespace("active".into()), false);
            store.draft.set("unsent".into());
            let original = store.desktop.active_id().unwrap();
            let (mut bridge, mut intents) = Bridge::recording();
            bridge.inspect_canonical = || {
                let mut candidate = fake_candidate("late");
                candidate.runtime_dir = crate::discovery::canonical_runtime_dir().unwrap();
                Ok(candidate)
            };
            store.bridge.replace(Some(bridge));
            store.open_agents_monitor();
            assert!(matches!(intents.try_recv(), Ok(Intent::Attach { .. })));
            store.open_agents_monitor();
            assert!(intents.try_recv().is_err());
            assert!(store.desktop.monitor_open());
            store.close_monitor();
            assert!(!store.desktop.monitor_open());
            assert_eq!(store.desktop.active_id(), Some(original));
            assert_eq!(store.draft.get_untracked(), "unsent");
            store.attach_live_host(false, || panic!("already attached"));
            assert_eq!(store.focus.get_untracked().as_deref(), Some("active"));
            assert_eq!(store.canonical_instance().unwrap().key(), "late");
            assert!(!store.owns_canonical_host());
        });
    }

    #[test]
    fn async_scan_updates_candidates_and_discards_stale_generations() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let _guard = rt.enter();
        let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
        let release_stale = Arc::new(Barrier::new(2));
        let stale_barrier = Arc::clone(&release_stale);

        harness.with_agent(move |_| {
            // Start a slow scan (generation 1) that blocks on a barrier.
            store.scan_with_discover(false, move || {
                stale_barrier.wait();
                vec![fake_candidate("stale-boot")]
            });
            // Non-blocking: candidates are still empty immediately after scan starts.
            assert!(store.candidates.get_untracked().is_empty());

            // Start a newer scan (generation 2) that completes immediately.
            store.scan_with_discover(true, || vec![fake_candidate("fresh-boot")]);
        });

        // Wait for generation 2 to land on the engine thread.
        for _ in 0..50 {
            harness.flush_tasks();
            let ready = harness.with_agent(move |_| {
                store
                    .candidates
                    .with_untracked(|c| c.iter().any(|x| x.status.boot_id == "fresh-boot"))
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        harness.with_agent(move |_| {
            let ids: Vec<String> = store
                .candidates
                .with_untracked(|c| c.iter().map(|x| x.status.boot_id.clone()).collect());
            assert_eq!(ids, vec!["fresh-boot"]);
            assert_eq!(
                store.toast.get_untracked(),
                Some(("1 running alan available".into(), true))
            );
        });

        // Now release generation 1 and verify it does NOT overwrite generation 2.
        release_stale.wait();
        std::thread::sleep(std::time::Duration::from_millis(30));
        harness.flush_tasks();
        harness.with_agent(move |_| {
            let ids: Vec<String> = store
                .candidates
                .with_untracked(|c| c.iter().map(|x| x.status.boot_id.clone()).collect());
            assert_eq!(ids, vec!["fresh-boot"]);
        });
    }

    #[test]
    fn composer_typing_guard_expires_after_one_second() {
        let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            assert!(!store.composer_typing_guarded());
            store.mark_composer_typing();
            assert!(store.composer_typing_guarded());
            store.set_composer_typing_instant(
                std::time::Instant::now().checked_sub(std::time::Duration::from_millis(1_100)),
            );
            assert!(!store.composer_typing_guarded());
        });
    }
}
