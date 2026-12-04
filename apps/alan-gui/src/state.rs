//! UI-thread store: discardable view state plus the latest owner projections.
//! Signals live on the engine thread; the worker reaches them only through
//! [`Update`] messages applied here.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;

use crate::cli_bridge::{
    MemoryListReport, MemoryShowReport, PackageEntry, ProjectInboxDto, ProjectRecordDto,
    RoutingOverview,
};
use crate::client::Snapshot;
use crate::discovery::{Candidate, attach_command, discover, search_roots};
use crate::host_runner::{LaunchMode, ManagedHost, Posture, ReifiedMount};
use crate::model::{Activity, FsEntry, FsPreview, PendingRequest};
use crate::tactile;
use crate::worker::{Bridge, Intent, Key, Update};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StageTab {
    #[default]
    Conversation,
    Tape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawerTab {
    #[default]
    Proc,
    Mnt,
    Fs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Mcp,
    Routing,
    Skills,
    Memory,
    General,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StyleEdition {
    #[default]
    Field,
    Swiss,
}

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
    pub link: Link,
    pub snap: Snapshot,
    /// Assistant text streamed since the last Tape commit.
    pub live: String,
    pub output_watermark: u64,
    pub managed: bool,
    pub project_name: Option<String>,
    pub project_dir: Option<PathBuf>,
    pub posture: String,
}

impl Instance {
    pub fn key(&self) -> &str {
        &self.candidate.status.boot_id
    }

    pub fn label(&self) -> String {
        self.project_name
            .clone()
            .unwrap_or_else(|| format!("alan · {}", self.candidate.short_id()))
    }

    pub fn agent_path(&self) -> String {
        self.agent.clone().unwrap_or_else(|| "/agent/root".into())
    }

    /// True when `self.snap` belongs to the currently selected Agent Process.
    pub fn snap_current(&self) -> bool {
        !self.snap.agent.is_empty() && self.snap.agent == self.agent_path()
    }

    pub fn begin_reattach(&mut self) -> u64 {
        self.focus_epoch += 1;
        self.agent = None;
        self.live.clear();
        self.output_watermark = 0;
        self.focus_epoch
    }

    pub fn select_agent(&mut self, agent: String) -> Option<u64> {
        if self.agent.as_deref() == Some(agent.as_str()) {
            return None;
        }
        self.focus_epoch += 1;
        self.agent = Some(agent);
        self.live.clear();
        self.output_watermark = 0;
        Some(self.focus_epoch)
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

    pub fn apply_snapshot(&mut self, snap: Snapshot, epoch: u64) {
        if epoch != self.focus_epoch {
            return;
        }
        if let Some(wanted) = self.agent.as_deref()
            && !snap.agent.is_empty()
            && snap.agent != wanted
        {
            return;
        }
        let agent_changed = snap.agent != self.snap.agent;
        if agent_changed
            || snap.messages != self.snap.messages
            || snap.activity != Activity::Running
        {
            self.live.clear();
            self.output_watermark = if agent_changed {
                snap.output_offset
            } else {
                self.output_watermark.max(snap.output_offset)
            };
        }
        self.snap = snap;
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
            Link::Live if !self.snap.requests.is_empty() => "needs you".into(),
            Link::Live => self.snap.activity.label().into(),
        }
    }

    pub fn attach_command(&self) -> String {
        attach_command(&self.candidate.runtime_dir, &self.agent_path())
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
pub struct Store {
    pub candidates: Signal<Vec<Candidate>>,
    pub instances: Signal<Vec<Instance>>,
    pub focus: Signal<Option<Key>>,
    pub draft: Signal<String>,
    pub answer_draft: Signal<String>,
    pub xray_open: Signal<bool>,
    pub palette_open: Signal<bool>,
    pub palette_query: Signal<String>,
    pub toast: Signal<Option<(String, bool)>>,
    /// Progressive disclosure: Action receipts and request evidence.
    pub actions_open: Signal<bool>,
    pub details_open: Signal<Option<String>>,
    /// Vintage mechanical click sound (default ON).
    pub sound_enabled: Signal<bool>,
    /// Hardware surface appearance: Field Silver (`Light`) or Field Black (`Dark`).
    pub theme: Signal<ThemeMode>,
    /// Visual typography & accent edition: `Field` (SF Mono + Signal Orange) or `Swiss` (SF Pro + Klein Blue).
    pub style: Signal<StyleEdition>,
    /// Launch options sheet for a picked folder: (dir, mode, posture).
    pub open_prompt: Signal<Option<(PathBuf, LaunchMode, Posture)>>,
    /// Quit confirmation modal when managed projects are actively running.
    pub confirm_quit: Signal<bool>,
    /// Center stage view tab: Conversation | Tape.
    pub stage_tab: Signal<StageTab>,
    /// Right workbench panel tab: `/proc` | `/mnt` | `/fs`.
    pub drawer_tab: Signal<DrawerTab>,
    /// Persistent bound projects from `alan project list`.
    pub projects: Signal<Vec<ProjectRecordDto>>,
    /// Currently selected `project_key` (persists even when sleeping).
    pub selected_project: Signal<Option<String>>,
    /// Workflow inbox digests for the currently selected project.
    pub project_inbox: Signal<Option<ProjectInboxDto>>,
    /// Inline `+ New Workstream` form disclosure on the sleeping project stage.
    pub workstream_form_open: Signal<bool>,
    /// Sidebar projects/instances whose workstreams & /proc tree is expanded.
    pub expanded_projects: Signal<HashSet<Key>>,
    /// Namespace Files explorer state for the focused instance.
    pub fs_path: Signal<String>,
    pub fs_entries: Signal<Vec<FsEntry>>,
    pub fs_preview: Signal<Option<FsPreview>>,
    /// Live `alan ns reify` Finder mount paths keyed by instance boot_id.
    pub mounted_paths: Signal<HashMap<Key, PathBuf>>,
    /// Dedicated Settings & Extensions Hub (`⌘,`).
    pub settings_open: Signal<bool>,
    pub settings_tab: Signal<SettingsTab>,
    pub packages: Signal<Vec<PackageEntry>>,
    pub routing: Signal<Option<RoutingOverview>>,
    pub memory_list: Signal<MemoryListReport>,
    pub memory_show: Signal<Option<MemoryShowReport>>,
    pub cli_busy: Signal<bool>,
    pub default_mode: Signal<LaunchMode>,
    pub default_posture: Signal<Posture>,
    bridge: Stored<Option<Bridge>>,
    managed_hosts: Stored<HashMap<Key, ManagedHost>>,
    reified_mounts: Stored<HashMap<Key, ReifiedMount>>,
    pending_wake_prompts: Stored<HashMap<PathBuf, Vec<(String, bool)>>>,
    waking_projects: Stored<HashSet<PathBuf>>,
}

impl Store {
    pub fn new() -> Self {
        Self {
            candidates: signal(Vec::new()),
            instances: signal(Vec::new()),
            focus: signal(None),
            draft: signal(String::new()),
            answer_draft: signal(String::new()),
            xray_open: signal(true),
            palette_open: signal(false),
            palette_query: signal(String::new()),
            toast: signal(None),
            actions_open: signal(false),
            details_open: signal(None),
            sound_enabled: signal(true),
            theme: signal(ThemeMode::Light),
            style: signal(StyleEdition::Field),
            open_prompt: signal(None),
            confirm_quit: signal(false),
            stage_tab: signal(StageTab::Conversation),
            drawer_tab: signal(DrawerTab::Proc),
            projects: signal(Vec::new()),
            selected_project: signal(None),
            project_inbox: signal(None),
            workstream_form_open: signal(false),
            expanded_projects: signal(HashSet::new()),
            fs_path: signal("/".to_string()),
            fs_entries: signal(Vec::new()),
            fs_preview: signal(None),
            mounted_paths: signal(HashMap::new()),
            settings_open: signal(false),
            settings_tab: signal(SettingsTab::Mcp),
            packages: signal(Vec::new()),
            routing: signal(None),
            memory_list: signal(MemoryListReport::default()),
            memory_show: signal(None),
            cli_busy: signal(false),
            default_mode: signal(LaunchMode::default()),
            default_posture: signal(Posture::Governed),
            bridge: stored(None),
            managed_hosts: stored(HashMap::new()),
            reified_mounts: stored(HashMap::new()),
            pending_wake_prompts: stored(HashMap::new()),
            waking_projects: stored(HashSet::new()),
        }
    }

    /// Start the aP worker and pump its updates on the engine thread. Detached
    /// from any view owner so re-renders never cancel the stream.
    pub fn start(self) {
        tactile::init(self.sound_enabled.get_untracked());
        let (bridge, mut updates) = Bridge::start();
        self.bridge.replace(Some(bridge));
        Owner::detached().run(move || {
            drop(spawn(async move {
                while let Some(update) = updates.recv().await {
                    self.apply(update);
                }
            }));
        });
        self.scan_with_feedback(false);
        self.refresh_projects();
    }

    pub fn toggle_theme(&self) {
        let next = match self.theme.get_untracked() {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        };
        self.theme.set(next);
        tactile::play(tactile::Click::Toggle);
    }

    pub fn toggle_style(&self) {
        let next = match self.style.get_untracked() {
            StyleEdition::Field => StyleEdition::Swiss,
            StyleEdition::Swiss => StyleEdition::Field,
        };
        self.style.set(next);
        tactile::play(tactile::Click::Toggle);
    }

    pub fn toggle_sound(&self) {
        let next = !self.sound_enabled.get_untracked();
        self.sound_enabled.set(next);
        tactile::set_enabled(next);
        if next {
            tactile::play(tactile::Click::Toggle);
        }
        self.toast.set(Some((
            if next {
                "Click sound on"
            } else {
                "Sound muted"
            }
            .into(),
            true,
        )));
    }

    fn send(&self, intent: Intent) {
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

    fn scan_with_feedback(&self, notify: bool) {
        let attached: Vec<String> = self
            .instances
            .with_untracked(|list| list.iter().map(|i| i.key().to_string()).collect());
        let found = discover(&search_roots())
            .into_iter()
            .filter(|c| !attached.contains(&c.status.boot_id))
            .collect::<Vec<_>>();
        let count = found.len();
        self.candidates.set(found);
        if notify {
            let note = match count {
                0 => "No other running alan found".to_string(),
                1 => "1 running alan available".to_string(),
                n => format!("{n} running alan available"),
            };
            self.toast.set(Some((note, true)));
        }
    }

    pub fn attach(&self, candidate: Candidate) {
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
                list.push(Instance {
                    candidate: candidate.clone(),
                    agent: None,
                    focus_epoch: 0,
                    link: Link::Attaching,
                    snap: Snapshot::default(),
                    live: String::new(),
                    output_watermark: 0,
                    managed: false,
                    project_name: None,
                    project_dir: None,
                    posture: String::new(),
                });
                attach_epoch = Some(0);
            }
        });
        self.select_instance(&key);
        if let Some(epoch) = attach_epoch {
            self.send(Intent::Attach { candidate, epoch });
        }
    }

    /// Pick a project directory via the native macOS folder sheet, then prompt
    /// for Resume/Fresh & trust posture before spawning `alan host serve`.
    pub fn pick_project(&self) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let mut dialog = OpenDialog::folders();
                dialog.title = Some("Open project in Alan".into());
                dialog.button_label = Some("Select".into());
                if let Ok(Some(mut paths)) = pick_paths(dialog).await
                    && let Some(dir) = paths.pop()
                {
                    let mode = store.default_mode.get_untracked();
                    let posture = store.default_posture.get_untracked();
                    store.open_prompt.set(Some((dir, mode, posture)));
                }
            }));
        });
    }

    /// Launch an isolated `alan host serve` child process for `project_dir`.
    pub fn open_project(&self, project_dir: PathBuf, mode: LaunchMode, posture: Posture) {
        if let Some(inst) = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| {
                    i.project_dir
                        .as_deref()
                        .is_some_and(|d| same_dir(d, &project_dir))
                })
                .cloned()
        }) {
            self.select_instance(inst.key());
            return;
        }
        let started_new = self
            .waking_projects
            .with(|set| mark_waking(set, &project_dir));
        if !started_new {
            return;
        }
        let store = *self;
        let label = crate::host_runner::project_label(&project_dir);
        self.settings_open.set(false);
        self.toast.set(Some((format!("Starting {label}…"), true)));
        Owner::detached().run(move || {
            drop(spawn(async move {
                let dir = project_dir.clone();
                let booted = blocking(move || {
                    let _ = crate::cli_bridge::bind_project_sync(&dir, None);
                    ManagedHost::spawn(&dir, mode, posture)
                })
                .await;
                store
                    .waking_projects
                    .with(|set| clear_waking(set, &project_dir));
                match booted {
                    Ok(Ok(host)) => {
                        store.attach_managed(host);
                        store.refresh_projects();
                    }
                    Ok(Err(err)) => store.handle_open_failure(&project_dir, format!("{err:#}")),
                    Err(err) => store.handle_open_failure(&project_dir, format!("{err}")),
                }
            }));
        });
    }

    fn handle_open_failure(&self, dir: &Path, err: String) {
        let focused_match = self
            .selected_project
            .get_untracked()
            .and_then(|key| {
                self.projects.with_untracked(|list| {
                    list.iter()
                        .find(|p| p.project_key == key)
                        .map(|p| same_dir(&p.canonical_root_path, dir))
                })
            })
            .unwrap_or(false);
        if focused_match {
            let drained = self
                .pending_wake_prompts
                .with(|map| take_wake_prompts(map, dir));
            if !drained.is_empty() {
                let current = self.draft.get_untracked();
                self.draft.set(merge_restored_draft(&current, &drained));
                self.toast.set(Some((
                    format!("Open failed (draft restored): {err}"),
                    false,
                )));
                return;
            }
        }
        self.toast.set(Some((format!("Open failed: {err}"), false)));
    }

    fn attach_managed(&self, host: ManagedHost) {
        let candidate = host.candidate.clone();
        let key = candidate.status.boot_id.clone();
        let name = host.project_name.clone();
        let dir = host.project_dir.clone();
        let posture = host.posture.clone();
        self.managed_hosts.with(|map| {
            map.insert(key.clone(), host);
        });
        self.candidates
            .update(|list| list.retain(|c| c.status.boot_id != key));
        let mut attach_epoch = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                if matches!(existing.link, Link::Lost(_)) {
                    attach_epoch = Some(existing.begin_reattach());
                }
            } else {
                list.push(Instance {
                    candidate: candidate.clone(),
                    agent: None,
                    focus_epoch: 0,
                    link: Link::Attaching,
                    snap: Snapshot::default(),
                    live: String::new(),
                    output_watermark: 0,
                    managed: true,
                    project_name: Some(name.clone()),
                    project_dir: Some(dir),
                    posture,
                });
                attach_epoch = Some(0);
            }
        });
        self.select_instance(&key);
        if let Some(epoch) = attach_epoch {
            self.send(Intent::Attach { candidate, epoch });
        }
        self.toast.set(Some((format!("{name} ready"), true)));
    }

    pub fn reattach(&self, key: &str) {
        let mut attach = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                let epoch = existing.begin_reattach();
                attach = Some((existing.candidate.clone(), epoch));
            }
        });
        if let Some((candidate, epoch)) = attach {
            self.send(Intent::Attach { candidate, epoch });
        }
    }

    /// Detach an external instance, or gracefully checkpoint & stop a managed one.
    pub fn detach(&self, key: &str) {
        self.send(Intent::Detach(key.to_string()));
        if let Some(mount) = self.reified_mounts.with(|map| map.remove(key)) {
            self.mounted_paths.update(|m| {
                m.remove(key);
            });
            drop(blocking(move || mount.unmount()));
        }
        let managed = self.managed_hosts.with(|map| map.remove(key));
        if let Some(host) = managed {
            drop(blocking(move || host.shutdown()));
        }
        self.instances
            .update(|list| list.retain(|i| i.key() != key));
        if self.focus.get_untracked().as_deref() == Some(key) {
            let next = self
                .instances
                .with_untracked(|l| l.first().map(|i| i.key().to_string()));
            if let Some(next_key) = next {
                self.select_instance(&next_key);
            } else {
                self.focus.set(None);
            }
        }
        self.scan();
    }

    pub fn running_managed_count(&self) -> usize {
        self.instances.with_untracked(|list| {
            list.iter()
                .filter(|i| i.managed && i.snap.activity == Activity::Running)
                .count()
        })
    }

    pub fn request_quit(&self) {
        if self.running_managed_count() > 0 {
            self.confirm_quit.set(true);
        } else {
            self.quit_now();
        }
    }

    pub fn quit_now(&self) {
        self.confirm_quit.set(false);
        let keys: Vec<Key> = self
            .instances
            .with_untracked(|l| l.iter().map(|i| i.key().to_string()).collect());
        for k in keys {
            self.send(Intent::Detach(k));
        }
        let hosts: Vec<ManagedHost> = self
            .managed_hosts
            .with(|map| map.drain().map(|(_, h)| h).collect());
        let mounts: Vec<ReifiedMount> = self
            .reified_mounts
            .with(|map| map.drain().map(|(_, m)| m).collect());
        self.mounted_paths.update(HashMap::clear);
        if hosts.is_empty() && mounts.is_empty() {
            nsh_core::element::desktop::quit();
        } else {
            Owner::detached().run(move || {
                drop(spawn(async move {
                    let _ = blocking(move || {
                        for mount in mounts {
                            mount.unmount();
                        }
                        for host in hosts {
                            host.shutdown();
                        }
                    })
                    .await;
                    nsh_core::element::desktop::quit();
                }));
            });
        }
    }

    pub fn focused(&self) -> Option<Instance> {
        let key = self.focus.get()?;
        self.instances
            .with(|list| list.iter().find(|i| i.key() == key).cloned())
    }

    pub fn focused_project(&self) -> Option<ProjectRecordDto> {
        if let Some(key) = self.selected_project.get()
            && let Some(p) = self
                .projects
                .with(|list| list.iter().find(|p| p.project_key == key).cloned())
        {
            return Some(p);
        }
        let dir = self.focused().and_then(|i| i.project_dir)?;
        self.projects.with(|list| {
            list.iter()
                .find(|p| same_dir(&p.canonical_root_path, &dir))
                .cloned()
        })
    }

    pub fn instance_for_project(&self, project: &ProjectRecordDto) -> Option<Instance> {
        self.instances.with(|list| {
            list.iter()
                .find(|i| {
                    i.project_dir
                        .as_deref()
                        .is_some_and(|dir| same_dir(dir, &project.canonical_root_path))
                })
                .cloned()
        })
    }

    pub fn select_project(&self, project_key: &str) {
        self.settings_open.set(false);
        self.selected_project.set(Some(project_key.to_string()));
        self.project_inbox.set(None);
        let project = self
            .projects
            .with_untracked(|list| list.iter().find(|p| p.project_key == project_key).cloned());
        if let Some(p) = project {
            if let Some(inst) = self.instance_for_project(&p) {
                self.focus.set(Some(inst.key().to_string()));
            } else {
                self.focus.set(None);
            }
            self.refresh_project_inbox(p.canonical_root_path);
        }
    }

    fn matched_project_for_instance(
        &self,
        key: &str,
    ) -> Option<crate::cli_bridge::ProjectRecordDto> {
        self.instances.with_untracked(|list| {
            self.projects.with_untracked(|projects| {
                matched_project_for_instance_in(list, projects, key).cloned()
            })
        })
    }

    pub fn select_instance(&self, key: &str) {
        self.settings_open.set(false);
        self.focus.set(Some(key.to_string()));
        self.project_inbox.set(None);
        if let Some(p) = self.matched_project_for_instance(key) {
            self.selected_project.set(Some(p.project_key));
            self.refresh_project_inbox(p.canonical_root_path);
        } else {
            self.selected_project.set(None);
        }
    }

    pub fn wake_selected_project(&self) {
        let Some(p) = self.focused_project() else {
            return;
        };
        if let Some(inst) = self.instance_for_project(&p) {
            self.select_instance(inst.key());
            return;
        }
        let mode = self.default_mode.get_untracked();
        let posture = self.default_posture.get_untracked();
        self.open_project(p.canonical_root_path, mode, posture);
    }

    pub fn submit(&self, steer: bool) {
        let body = self.draft.get_untracked();
        if body.trim().is_empty() {
            return;
        }
        if let Some(instance) = self.focused() {
            if instance.link != Link::Live {
                self.toast.set(Some((
                    "Cannot send while disconnected; draft preserved".into(),
                    false,
                )));
                return;
            }
            let key = instance.key().to_string();
            self.send(Intent::Submit { key, body, steer });
            self.draft.set(String::new());
            return;
        }
        if let Some(project) = self.focused_project() {
            let dir = project.canonical_root_path.clone();
            self.pending_wake_prompts
                .with(|map| enqueue_wake_prompt(map, &dir, body, steer));
            self.draft.set(String::new());
            self.wake_selected_project();
            return;
        }
        self.toast.set(Some((
            "Select or open a project before sending".into(),
            false,
        )));
    }

    pub fn respond(&self, attention: &Attention, answer: &str) {
        self.send(Intent::Respond {
            key: attention.key.clone(),
            agent: attention.agent.clone(),
            request_id: attention.request.id.clone(),
            bytes: attention.request.response_bytes(answer),
        });
        self.answer_draft.set(String::new());
    }

    pub fn interrupt(&self) {
        if let Some(key) = self.focus.get_untracked() {
            self.send(Intent::Interrupt(key));
        }
    }

    pub fn continue_queue(&self) {
        if let Some(key) = self.focus.get_untracked() {
            self.send(Intent::ContinueQueue(key));
        }
    }

    pub fn focus_agent(&self, key: &str, agent: String) {
        let expected_project = self
            .matched_project_for_instance(key)
            .map(|p| p.project_key);
        let focus = self.focus.get_untracked();
        let selected = self.selected_project.get_untracked();
        if should_sync_instance_for_focus(
            focus.as_deref(),
            selected.as_deref(),
            key,
            expected_project.as_deref(),
        ) {
            self.select_instance(key);
        } else {
            self.settings_open.set(false);
        }
        let mut next_epoch = None;
        self.edit(key, |i| next_epoch = i.select_agent(agent.clone()));
        if let Some(epoch) = next_epoch {
            self.send(Intent::FocusAgent {
                key: key.to_string(),
                agent,
                epoch,
            });
        }
    }

    pub fn toggle_project_tree(&self, key: &str) {
        self.expanded_projects.update(|set| {
            if !set.remove(key) {
                set.insert(key.to_string());
            }
        });
    }

    pub fn browse_fs(&self, path: String) {
        let Some(key) = self.focus.get_untracked() else {
            return;
        };
        self.fs_path.set(path.clone());
        self.fs_preview.set(None);
        self.send(Intent::Browse { key, path });
    }

    pub fn preview_fs(&self, path: String) {
        let Some(key) = self.focus.get_untracked() else {
            return;
        };
        self.send(Intent::Preview { key, path });
    }

    pub fn rollback(&self, turns: usize) {
        let Some(key) = self.focus.get_untracked() else {
            return;
        };
        self.send(Intent::Rollback { key, turns });
    }

    pub fn open_settings(&self) {
        let tab = self.settings_tab.get_untracked();
        self.open_settings_tab(tab);
    }

    pub fn open_settings_tab(&self, tab: SettingsTab) {
        self.settings_tab.set(tab);
        self.settings_open.set(true);
        match tab {
            SettingsTab::Mcp | SettingsTab::Skills => self.refresh_packages(),
            SettingsTab::Routing => self.refresh_routing(),
            SettingsTab::Memory => self.refresh_memory("all".into(), String::new()),
            SettingsTab::General => {}
        }
    }

    pub fn toggle_finder_mount(&self, key: &str) {
        if let Some(mount) = self.reified_mounts.with(|map| map.remove(key)) {
            self.mounted_paths.update(|m| {
                m.remove(key);
            });
            self.toast
                .set(Some(("Unmounting Finder view…".into(), true)));
            Owner::detached().run(move || {
                drop(spawn(async move {
                    let _ = blocking(move || mount.unmount()).await;
                }));
            });
            return;
        }
        let Some(instance) = self
            .instances
            .with_untracked(|l| l.iter().find(|i| i.key() == key).cloned())
        else {
            return;
        };
        let mount_dir =
            std::env::temp_dir().join(format!("alan-finder-{}", instance.candidate.short_id()));
        let runtime_dir = instance.candidate.runtime_dir;
        let store = *self;
        let k = key.to_string();
        self.toast
            .set(Some(("Mounting namespace in Finder…".into(), true)));
        Owner::detached().run(move || {
            drop(spawn(async move {
                let target = mount_dir.clone();
                let mounted = blocking(move || ReifiedMount::spawn(&runtime_dir, &target)).await;
                match mounted {
                    Ok(Ok(mount)) => {
                        let shown = mount.mount_dir.clone();
                        store.reified_mounts.with(|map| {
                            map.insert(k.clone(), mount);
                        });
                        store.mounted_paths.update(|m| {
                            m.insert(k, shown.clone());
                        });
                        drop(reveal_path(shown.clone()));
                        store
                            .toast
                            .set(Some((format!("Mounted at {}", shown.display()), true)));
                    }
                    Ok(Err(err)) => store
                        .toast
                        .set(Some((format!("Mount failed: {err:#}"), false))),
                    Err(err) => store
                        .toast
                        .set(Some((format!("Mount failed: {err}"), false))),
                }
            }));
        });
    }

    pub fn copy_attach(&self) {
        if let Some(instance) = self.focused() {
            drop(set_clipboard(instance.attach_command()));
            self.toast
                .set(Some(("Copied alan attach command".into(), true)));
        }
    }

    /// Pending decisions across attached instances, grouped by instance.
    pub fn attention(&self) -> Vec<Attention> {
        self.instances.with(|list| collect_attention(list))
    }

    fn apply(&self, update: Update) {
        match update {
            Update::Attaching { key, epoch } => self.edit(&key, |i| i.apply_attaching(epoch)),
            Update::Live { key, agent, epoch } => {
                let mut accepted = false;
                self.edit(&key, |i| accepted = i.apply_live(agent, epoch));
                if accepted {
                    let project_dir = self.instances.with_untracked(|list| {
                        list.iter()
                            .find(|i| i.key() == key)
                            .and_then(|i| i.project_dir.clone())
                    });
                    if let Some(dir) = project_dir {
                        let queued = self
                            .pending_wake_prompts
                            .with(|map| take_wake_prompts(map, &dir));
                        for (wake_body, steer) in queued {
                            self.send(Intent::Submit {
                                key: key.clone(),
                                body: wake_body,
                                steer,
                            });
                        }
                    }
                }
                if accepted
                    && self.drawer_tab.get_untracked() == DrawerTab::Fs
                    && self.xray_open.get_untracked()
                    && self.focus.get_untracked().as_deref() == Some(key.as_str())
                {
                    let path = self.fs_path.get_untracked();
                    self.send(Intent::Browse { key, path });
                }
            }
            Update::Snapshot { key, epoch, snap } => {
                self.edit(&key, |i| i.apply_snapshot(*snap, epoch))
            }
            Update::Output {
                key,
                agent,
                epoch,
                end_offset,
                text,
            } => self.edit(&key, |i| i.apply_output(&agent, &text, end_offset, epoch)),
            Update::FsDir { key, path, entries } => {
                if self.focus.get_untracked().as_deref() == Some(key.as_str()) {
                    self.fs_path.set(path);
                    self.fs_entries.set(entries);
                }
            }
            Update::FsFile { key, preview } => {
                if self.focus.get_untracked().as_deref() == Some(key.as_str()) {
                    self.fs_preview.set(Some(preview));
                }
            }
            Update::Lost { key, reason } => self.edit(&key, |i| i.link = Link::Lost(reason)),
            Update::Detached(_) => {}
            Update::Receipt { message, ok, .. } => self.toast.set(Some((message, ok))),
            Update::SubmitFailed { body, message, .. } => {
                if self.draft.with_untracked(|d| d.trim().is_empty()) {
                    self.draft.set(body);
                }
                self.toast.set(Some((message, false)));
            }
        }
    }

    fn edit(&self, key: &str, f: impl FnOnce(&mut Instance)) {
        self.instances.update(|list| {
            if let Some(instance) = list.iter_mut().find(|i| i.key() == key) {
                f(instance);
            }
        });
    }
}

pub fn collect_attention(list: &[Instance]) -> Vec<Attention> {
    let mut out = Vec::new();
    for instance in list
        .iter()
        .filter(|i| i.link == Link::Live && i.snap_current())
    {
        let agent = instance.snap.agent.clone();
        for request in &instance.snap.requests {
            out.push(Attention {
                key: instance.key().to_string(),
                agent: agent.clone(),
                instance_label: instance.label(),
                source: format!("{agent}/requests/{}", request.id),
                request: request.clone(),
            });
        }
    }
    out
}

/// Short, single-line preview for rail rows and palette entries.
pub fn preview(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .replace('`', "");
    if line.chars().count() <= max {
        line
    } else {
        format!(
            "{}…",
            line.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn matched_project_for_instance_in<'a>(
    instances: &[Instance],
    projects: &'a [crate::cli_bridge::ProjectRecordDto],
    key: &str,
) -> Option<&'a crate::cli_bridge::ProjectRecordDto> {
    let dir = instances
        .iter()
        .find(|i| i.key() == key)
        .and_then(|i| i.project_dir.as_ref())?;
    projects
        .iter()
        .find(|p| same_dir(&p.canonical_root_path, dir))
}

fn should_sync_instance_for_focus(
    current_focus: Option<&str>,
    selected_project: Option<&str>,
    target_key: &str,
    expected_project: Option<&str>,
) -> bool {
    current_focus != Some(target_key) || selected_project != expected_project
}

fn enqueue_wake_prompt(
    map: &mut HashMap<PathBuf, Vec<(String, bool)>>,
    dir: &Path,
    body: String,
    steer: bool,
) {
    if let Some((_, queue)) = map.iter_mut().find(|(k, _)| same_dir(k, dir)) {
        queue.push((body, steer));
    } else {
        map.insert(dir.to_path_buf(), vec![(body, steer)]);
    }
}

fn take_wake_prompts(
    map: &mut HashMap<PathBuf, Vec<(String, bool)>>,
    dir: &Path,
) -> Vec<(String, bool)> {
    let matched_key = map.keys().find(|k| same_dir(k, dir)).cloned();
    matched_key.and_then(|k| map.remove(&k)).unwrap_or_default()
}

fn mark_waking(set: &mut HashSet<PathBuf>, dir: &Path) -> bool {
    if set.iter().any(|p| same_dir(p, dir)) {
        return false;
    }
    set.insert(dir.to_path_buf());
    true
}

fn clear_waking(set: &mut HashSet<PathBuf>, dir: &Path) {
    set.retain(|p| !same_dir(p, dir));
}

fn merge_restored_draft(current: &str, drained: &[(String, bool)]) -> String {
    let mut parts: Vec<&str> = drained.iter().map(|(body, _)| body.as_str()).collect();
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::HostStatus;

    fn instance(boot: &str, link: Link, requests: usize) -> Instance {
        let mut snap = Snapshot {
            agent: "/agent/7".into(),
            ..Snapshot::default()
        };
        for n in 0..requests {
            snap.requests.push(PendingRequest::from_files(
                &format!("r{n}"),
                "confirmation",
                "Run tests",
                "{}",
            ));
        }
        Instance {
            candidate: Candidate {
                runtime_dir: "/tmp/alan-x".into(),
                status: HostStatus {
                    version: 2,
                    local_attachment_protocol_version: 4,
                    boot_id: boot.into(),
                    pid: 1,
                    readiness: "ready".into(),
                    socket: "/tmp/alan-x/Alan OS/namespace.ap.sock".into(),
                },
            },
            agent: Some("/agent/7".into()),
            focus_epoch: 0,
            link,
            snap,
            live: String::new(),
            output_watermark: 0,
            managed: false,
            project_name: None,
            project_dir: None,
            posture: String::new(),
        }
    }

    #[test]
    fn managed_instance_uses_project_name_as_label() {
        let mut i = instance("cccccccc-1", Link::Live, 0);
        i.managed = true;
        i.project_name = Some("alan".into());
        assert_eq!(i.label(), "alan");
    }

    #[test]
    fn attention_spans_live_instances_only_with_routable_sources() {
        let list = vec![
            instance("aaaaaaaa-1", Link::Live, 2),
            instance("bbbbbbbb-2", Link::Lost("gone".into()), 1),
        ];
        let attention = collect_attention(&list);
        assert_eq!(attention.len(), 2);
        assert_eq!(attention[1].agent, "/agent/7");
        assert_eq!(attention[1].source, "/agent/7/requests/r1");
        assert_eq!(attention[0].instance_label, "alan · aaaaaaaa");
        assert_eq!(list[0].state_text(), "needs you");
        assert_eq!(list[1].state_text(), "disconnected");
    }

    #[test]
    fn attention_identity_and_equality_distinguish_agent_processes() {
        let mut root_inst = instance("aaaaaaaa-1", Link::Live, 1);
        root_inst.agent = Some("/agent/root".into());
        root_inst.snap.agent = "/agent/root".into();
        root_inst.snap.requests[0].id = "r0".into();
        let mut child_inst = root_inst.clone();
        child_inst.agent = Some("/agent/7".into());
        child_inst.snap.agent = "/agent/7".into();
        let a_root = collect_attention(&[root_inst]).pop().unwrap();
        let a_child = collect_attention(&[child_inst]).pop().unwrap();
        assert_ne!(a_root.identity(), a_child.identity());
        assert_ne!(a_root, a_child);
    }

    #[test]
    fn collect_attention_suppresses_stale_snapshot_during_agent_switch() {
        let mut switching = instance("aaaaaaaa-1", Link::Live, 1);
        switching.agent = Some("/agent/9".into());
        assert!(!switching.snap_current());
        assert_eq!(switching.state_text(), "switching");
        assert!(collect_attention(std::slice::from_ref(&switching)).is_empty());

        switching.snap.agent = "/agent/9".into();
        assert!(switching.snap_current());
        let attention = collect_attention(&[switching]);
        assert_eq!(attention.len(), 1);
        assert_eq!(attention[0].agent, "/agent/9");
    }

    #[test]
    fn root_replacement_at_same_epoch_advances_selected_agent_and_snapshot() {
        let mut inst = instance("aaaaaaaa-1", Link::Live, 1);
        assert!(inst.apply_live("/agent/8".into(), 0));
        assert_eq!(inst.agent.as_deref(), Some("/agent/8"));
        assert!(!inst.snap_current());
        assert_eq!(inst.state_text(), "switching");
        assert!(collect_attention(std::slice::from_ref(&inst)).is_empty());

        inst.apply_output("/agent/7", "stale", 10, 0);
        assert!(inst.live.is_empty());

        let mut replacement = Snapshot {
            agent: "/agent/8".into(),
            activity: Activity::Running,
            ..Snapshot::default()
        };
        replacement.requests.push(PendingRequest::from_files(
            "r0",
            "confirmation",
            "Approve replacement",
            "{}",
        ));
        inst.apply_snapshot(replacement, 0);
        assert!(inst.snap_current());
        inst.apply_output("/agent/8", "live ok", 7, 0);
        assert_eq!(inst.live, "live ok");
        let attention = collect_attention(&[inst]);
        assert_eq!(attention.len(), 1);
        assert_eq!(attention[0].agent, "/agent/8");
    }

    #[test]
    fn stale_epoch_updates_are_ignored_after_rapid_agent_switch() {
        let mut inst = instance("aaaaaaaa-1", Link::Live, 0);
        assert_eq!(inst.select_agent("/agent/8".into()), Some(1));
        assert_eq!(inst.select_agent("/agent/9".into()), Some(2));

        assert!(!inst.apply_live("/agent/8".into(), 1));
        assert_eq!(inst.agent.as_deref(), Some("/agent/9"));
        inst.apply_snapshot(
            Snapshot {
                agent: "/agent/8".into(),
                ..Snapshot::default()
            },
            1,
        );
        assert_eq!(inst.snap.agent, "/agent/7");

        assert!(inst.apply_live("/agent/9".into(), 2));
        inst.apply_snapshot(
            Snapshot {
                agent: "/agent/9".into(),
                activity: Activity::Running,
                ..Snapshot::default()
            },
            2,
        );
        inst.apply_output("/agent/8", "stale", 5, 1);
        inst.apply_output("/agent/9", "fresh", 5, 2);
        assert_eq!(inst.snap.agent, "/agent/9");
        assert_eq!(inst.live, "fresh");
    }

    #[test]
    fn late_output_chunks_before_snapshot_watermark_are_ignored() {
        let mut inst = instance("aaaaaaaa-1", Link::Live, 0);
        inst.snap.activity = Activity::Running;
        inst.apply_output("/agent/7", "hel", 10, 0);
        assert_eq!(inst.live, "hel");

        inst.apply_snapshot(
            Snapshot {
                agent: "/agent/7".into(),
                activity: Activity::Idle,
                output_offset: 25,
                ..Snapshot::default()
            },
            0,
        );
        assert!(inst.live.is_empty());
        assert_eq!(inst.output_watermark, 25);

        // Late chunk already covered by the committed snapshot must not recreate `live`.
        inst.apply_output("/agent/7", "lo world", 25, 0);
        assert!(inst.live.is_empty());

        // Later output from a new turn beyond the watermark streams normally.
        inst.apply_output("/agent/7", "next", 32, 0);
        assert_eq!(inst.live, "next");
    }

    #[test]
    fn preview_is_single_line_and_bounded() {
        assert_eq!(preview("\n  hello world\nmore", 20), "hello world");
        assert_eq!(preview("abcdefgh", 5), "abcd…");
    }

    #[test]
    fn v03_workbench_defaults_match_spec() {
        assert_eq!(StageTab::default(), StageTab::Conversation);
        assert_eq!(DrawerTab::default(), DrawerTab::Proc);
        assert_eq!(ThemeMode::default(), ThemeMode::Light);
        assert_eq!(StyleEdition::default(), StyleEdition::Field);
        let dir = std::env::temp_dir();
        assert!(same_dir(&dir, &dir));
    }

    #[test]
    fn concurrent_wake_prompts_preserve_per_project_fifo_and_lock() {
        let mut prompts = HashMap::new();
        let dir_a = PathBuf::from("/tmp/proj-a");
        let dir_b = PathBuf::from("/tmp/proj-b");
        enqueue_wake_prompt(&mut prompts, &dir_a, "first-a".into(), false);
        enqueue_wake_prompt(&mut prompts, &dir_b, "first-b".into(), true);
        enqueue_wake_prompt(&mut prompts, &dir_a, "second-a".into(), true);

        assert_eq!(
            take_wake_prompts(&mut prompts, &dir_a),
            vec![("first-a".into(), false), ("second-a".into(), true)]
        );
        assert!(take_wake_prompts(&mut prompts, &dir_a).is_empty());
        assert_eq!(
            take_wake_prompts(&mut prompts, &dir_b),
            vec![("first-b".into(), true)]
        );

        let mut waking = HashSet::new();
        assert!(mark_waking(&mut waking, &dir_a));
        assert!(!mark_waking(&mut waking, &dir_a));
        assert!(mark_waking(&mut waking, &dir_b));
        clear_waking(&mut waking, &dir_a);
        assert!(mark_waking(&mut waking, &dir_a));

        assert_eq!(
            merge_restored_draft("", &[("p1".into(), false), ("p2".into(), true)]),
            "p1\n\np2"
        );
        assert_eq!(
            merge_restored_draft("typing", &[("p1".into(), false)]),
            "p1\n\ntyping"
        );
    }

    #[test]
    fn focus_agent_syncs_instance_and_project_selection() {
        let mut inst_a = instance("aaaaaaaa-1", Link::Live, 0);
        inst_a.project_dir = Some(PathBuf::from("/tmp/proj-a"));
        let mut inst_b = instance("bbbbbbbb-1", Link::Live, 0);
        inst_b.project_dir = Some(PathBuf::from("/tmp/proj-b"));
        let inst_adhoc = instance("cccccccc-1", Link::Live, 0);

        let projects = vec![
            crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-a".into(),
                canonical_root_path: PathBuf::from("/tmp/proj-a"),
                grant_ref: None,
                counts: crate::cli_bridge::ProjectCountsDto::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: Vec::new(),
            },
            crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-b".into(),
                canonical_root_path: PathBuf::from("/tmp/proj-b"),
                grant_ref: None,
                counts: crate::cli_bridge::ProjectCountsDto::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: Vec::new(),
            },
        ];

        let instances = vec![inst_a, inst_b, inst_adhoc];
        let matched_b = matched_project_for_instance_in(&instances, &projects, "bbbbbbbb-1")
            .map(|p| p.project_key.as_str());
        assert_eq!(matched_b, Some("proj-b"));
        assert!(matched_project_for_instance_in(&instances, &projects, "cccccccc-1").is_none());

        // Switching across instances A -> B must synchronize selection and inbox.
        assert!(should_sync_instance_for_focus(
            Some("aaaaaaaa-1"),
            Some("proj-a"),
            "bbbbbbbb-1",
            matched_b,
        ));
        // Switching agents inside the already-synchronized instance must not clear inbox.
        assert!(!should_sync_instance_for_focus(
            Some("bbbbbbbb-1"),
            Some("proj-b"),
            "bbbbbbbb-1",
            matched_b,
        ));
        // Desynced project for the active instance must resynchronize.
        assert!(should_sync_instance_for_focus(
            Some("bbbbbbbb-1"),
            Some("proj-a"),
            "bbbbbbbb-1",
            matched_b,
        ));
        // Ad-hoc instance with no project must clear stale selected_project.
        assert!(should_sync_instance_for_focus(
            Some("cccccccc-1"),
            Some("proj-a"),
            "cccccccc-1",
            None,
        ));
    }
}
