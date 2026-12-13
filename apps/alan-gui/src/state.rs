//! UI-thread store: discardable view state plus the latest owner projections.
//! Signals live on the engine thread; the worker reaches them only through
//! [`Update`] messages applied here.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nsh_core::file_dialog::OpenDialog;
use nsh_core::prelude::*;
use nsh_ui_sdk::{AgentChoice, AgentItem};

use crate::cli_bridge::{
    MemoryListReport, MemoryShowReport, PackageEntry, ProjectRecordDto, RoutingOverview,
    SavedGrantDto, canonical_grant_id_for_path, save_host_grant_sync,
};
use crate::client::Snapshot;
use crate::discovery::{Candidate, attach_command, discover, search_roots};
use crate::host_runner::{LaunchMode, ManagedHost, Posture, ReifiedMount};
pub use crate::model::MountChip;
use crate::model::{
    Activity, FsEntry, FsPreview, PendingRequest, parse_submission_intent,
    turns_to_rollback_to_frame,
};
use crate::worker::{Bridge, Control, Intent, Key, Update};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmedSubmitTarget {
    Instance { instance_key: String, agent: String },
    Project { project_key: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StageTab {
    #[default]
    Conversation,
    Tape,
    Changes,
}

impl AgentChoice for StageTab {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::Tape => "tape",
            Self::Changes => "changes",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "conversation" | "chat" => Some(Self::Conversation),
            "tape" => Some(Self::Tape),
            "changes" | "diff" => Some(Self::Changes),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("conversation", "Chat"),
            AgentItem::new("tape", "Tape"),
            AgentItem::new("changes", "Changes"),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TapeFilter {
    #[default]
    All,
    Tools,
    Checkpoints,
}

impl AgentChoice for TapeFilter {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Tools => "tools",
            Self::Checkpoints => "checkpoints",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "tools" | "tool" => Some(Self::Tools),
            "checkpoints" | "checkpoint" => Some(Self::Checkpoints),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("all", "All"),
            AgentItem::new("tools", "Tools"),
            AgentItem::new("checkpoints", "Checkpoints"),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawerTab {
    #[default]
    Mnt,
    Usage,
    Fs,
}

impl AgentChoice for DrawerTab {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Mnt => "context",
            Self::Usage => "usage",
            Self::Fs => "files",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "context" | "mnt" | "mounts" => Some(Self::Mnt),
            "usage" | "budget" => Some(Self::Usage),
            "files" | "fs" => Some(Self::Fs),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("context", "Context"),
            AgentItem::new("usage", "Usage"),
            AgentItem::new("files", "Files"),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
    Routing,
    Mcp,
    Skills,
    Memory,
}

impl AgentChoice for SettingsTab {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Routing => "routing",
            Self::Skills => "skills",
            Self::Memory => "memory",
            Self::General => "general",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mcp" => Some(Self::Mcp),
            "routing" => Some(Self::Routing),
            "skills" => Some(Self::Skills),
            "memory" => Some(Self::Memory),
            "general" => Some(Self::General),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("general", "General"),
            AgentItem::new("routing", "Connections & Routing"),
            AgentItem::new("mcp", "MCP Servers"),
            AgentItem::new("skills", "Skills & Packages"),
            AgentItem::new("memory", "Memory"),
        ]
    }
}

/// Appearance preference. `System` follows macOS live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    /// Resolves the preference against the current system appearance.
    pub fn resolve(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// `System → Light → Dark → System`.
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

impl AgentChoice for ThemeMode {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" | "black" => Some(Self::Dark),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("system", "System"),
            AgentItem::new("light", "Light"),
            AgentItem::new("dark", "Dark"),
        ]
    }
}

/// Parses a saved or launch-time theme value; unknown values follow the system.
pub fn parse_theme_mode(raw: &str) -> ThemeMode {
    ThemeMode::from_wire(raw).unwrap_or_default()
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
        if !self.snap.root_agent.is_empty() && path != self.snap.root_agent {
            let pid = path.rsplit('/').next().unwrap_or(&path);
            Some(format!("#{pid}"))
        } else {
            None
        }
    }

    /// True when `self.snap` belongs to the currently selected Agent Process.
    pub fn snap_current(&self) -> bool {
        !self.snap.agent.is_empty() && self.snap.agent == self.agent_path()
    }

    pub fn begin_reattach(&mut self) -> u64 {
        self.focus_epoch += 1;
        self.snap.observed = None;
        self.snap.peers_observed = None;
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
        self.snap.observed = None;
        self.snap.peers_observed = None;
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

    pub fn apply_snapshot(&mut self, mut snap: Snapshot, epoch: u64) {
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
        if !agent_changed {
            snap.peers = std::mem::take(&mut self.snap.peers);
            snap.peers_observed = self.snap.peers_observed;
            if snap.census_complete {
                snap.peers
                    .retain(|peer| snap.processes.iter().any(|p| p.agent_path == peer.path));
            }
        }
        crate::submissions::reconcile(&mut self.writes, &snap);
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
}

#[derive(Clone, Copy)]
pub struct Store {
    pub(crate) desktop: crate::desktop::Desktop,
    pub candidates: Signal<Vec<Candidate>>,
    pub instances: Signal<Vec<Instance>>,
    pub focus: Signal<Option<Key>>,
    pub draft: Signal<String>,
    pub answer_draft: Signal<String>,
    pub drawer_open: Signal<bool>,
    pub drawer_pinned: Signal<bool>,
    pub palette_open: Signal<bool>,
    pub(crate) choosing_boot: Signal<Option<PathBuf>>,
    pub palette_query: Signal<String>,
    pub mount_chips: Signal<Vec<MountChip>>,
    pub mount_picker_open: Signal<bool>,
    pub mount_picker_query: Signal<String>,
    pub recent_mount_grants: Signal<Vec<String>>,
    pub saved_grants: Signal<Vec<SavedGrantDto>>,
    yield_selection: Signal<Option<String>>,
    pub yield_inspect_open: Signal<bool>,
    pub(crate) receipts: Signal<Vec<crate::submissions::ChildReceipt>>,
    pub toast: Signal<Option<(String, bool)>>,
    pub viewport_notice: Signal<Option<String>>,
    /// Progressive disclosure: Action receipts and request evidence.
    pub actions_open: Signal<bool>,
    pub details_open: Signal<Option<String>>,
    /// Appearance preference (`System` follows macOS).
    pub theme: Signal<ThemeMode>,
    /// Whether the active project's agent list (Root, Workstreams, Processes) is expanded
    /// in the sidebar.
    pub rack_bay_open: Signal<bool>,
    /// Whether the left sidebar is visible.
    pub sidebar_open: Signal<bool>,
    /// Live root window width in points.
    pub window_width: Signal<f32>,
    /// Launch options sheet for a picked folder: (dir, mode, posture).
    pub open_prompt: Signal<Option<(PathBuf, LaunchMode, Posture)>>,
    /// Mirror boolean for `open_prompt.is_some()` used by `AgentLayerStack` / `use_dialog_parts`.
    pub open_prompt_open: Signal<bool>,
    /// Quit confirmation modal when managed projects are actively running.
    pub confirm_quit: Signal<bool>,
    pub(crate) stop_target: Signal<Option<Key>>,
    pub(crate) quitting: Signal<bool>,
    pub(crate) stopping: Signal<usize>,
    pub(crate) stop_failures: Signal<Vec<String>>,
    mounting: Signal<HashSet<Key>>,
    /// Center stage view tab: Conversation | Tape | Changes.
    pub stage_tab: Signal<StageTab>,
    /// Turing Tape filter (`All | Tools | Checkpoints`).
    pub tape_filter: Signal<TapeFilter>,
    /// Focused diff file path selected for the Changes viewport.
    pub viewport_diff_file: Signal<Option<String>>,
    /// Highlighted tape frame index selected for the Tape viewport.
    pub viewport_tape_frame: Signal<Option<usize>>,
    /// Right workbench panel tab: Mounts & Inbox (`Mnt`) | Files (`Fs`).
    pub drawer_tab: Signal<DrawerTab>,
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
    pub mcp_json_draft: Signal<String>,
    pub mcp_allow_net: Signal<bool>,
    pub memory_domain: Signal<String>,
    pub memory_query: Signal<String>,
    bridge: Stored<Option<Bridge>>,
    managed_hosts: Stored<HashMap<Key, ManagedHost>>,
    reified_mounts: Stored<HashMap<Key, ReifiedMount>>,
    // Only the callback owning this launch can promote its prompts to a boot.
    pending_start_prompts: Stored<HashMap<PathBuf, Vec<PendingStartPrompt>>>,
    awaiting_root: Stored<HashMap<Key, BoundPrompts>>,
    pub(crate) waking_projects: Signal<HashSet<PathBuf>>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        Self {
            desktop: crate::desktop::Desktop::new(),
            candidates: signal(Vec::new()),
            instances: signal(Vec::new()),
            focus: signal(None),
            draft: signal(String::new()),
            answer_draft: signal(String::new()),
            drawer_open: signal(false),
            drawer_pinned: signal(false),
            palette_open: signal(false),
            choosing_boot: signal(None),
            palette_query: signal(String::new()),
            mount_chips: signal(Vec::new()),
            mount_picker_open: signal(false),
            mount_picker_query: signal(String::new()),
            recent_mount_grants: signal(Vec::new()),
            saved_grants: signal(Vec::new()),
            yield_selection: signal(None),
            yield_inspect_open: signal(false),
            receipts: signal(Vec::new()),
            toast: signal(None),
            viewport_notice: signal(None),
            actions_open: signal(false),
            details_open: signal(None),
            theme: signal(ThemeMode::System),
            rack_bay_open: signal(true),
            sidebar_open: signal(false),
            window_width: signal(1280.0),
            open_prompt: signal(None),
            open_prompt_open: signal(false),
            confirm_quit: signal(false),
            stop_target: signal(None),
            quitting: signal(false),
            stopping: signal(0),
            stop_failures: signal(Vec::new()),
            mounting: signal(HashSet::new()),
            stage_tab: signal(StageTab::Conversation),
            tape_filter: signal(TapeFilter::All),
            viewport_diff_file: signal(None),
            viewport_tape_frame: signal(None),
            drawer_tab: signal(DrawerTab::Mnt),
            projects: signal(Vec::new()),
            selected_project: signal(None),
            last_saved_project: signal(None),
            project_inbox: signal(crate::store_cli::Inbox::Unavailable),
            workstream_form_open: signal(false),
            workstream_name: signal(String::new()),
            workstream_scope: signal(String::new()),
            workstream_persistence: signal("persistent"),
            workstream_write_mode: signal("read-only"),
            expanded_projects: signal(HashSet::new()),
            fs_path: signal("/".to_string()),
            fs_entries: signal(Vec::new()),
            fs_preview: signal(None),
            mounted_paths: signal(HashMap::new()),
            settings_open: signal(false),
            settings_tab: signal(SettingsTab::General),
            packages: signal(Vec::new()),
            routing: signal(None),
            memory_list: signal(MemoryListReport::default()),
            memory_show: signal(None),
            cli_busy: signal(false),
            default_mode: signal(LaunchMode::default()),
            default_posture: signal(Posture::Governed),
            mcp_json_draft: signal(String::new()),
            mcp_allow_net: signal(false),
            memory_domain: signal("all".to_string()),
            memory_query: signal(String::new()),
            bridge: stored(None),
            managed_hosts: stored(HashMap::new()),
            reified_mounts: stored(HashMap::new()),
            pending_start_prompts: stored(HashMap::new()),
            awaiting_root: stored(HashMap::new()),
            waking_projects: signal(HashSet::new()),
        }
    }

    /// Start the aP worker and pump its updates on the engine thread. Detached
    /// from any view owner so re-renders never cancel the stream.
    pub fn start(self) {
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
        self.refresh_host_grants();
    }

    pub fn persist_prefs(&self) {
        let selected = self.selected_project.get_untracked();
        self.last_saved_project.set(selected.clone());
        let prefs = crate::prefs::GuiPrefs {
            last_project_key: selected,
            theme: Some(self.theme.get_untracked().to_wire().to_string()),
            default_posture: Some(self.default_posture.get_untracked().to_wire().to_string()),
        };
        crate::prefs::save(&prefs);
    }

    /// Cycles `System → Light → Dark` and persists the choice.
    pub fn cycle_theme(&self) {
        self.set_theme(self.theme.get_untracked().next());
    }

    pub fn set_theme(&self, mode: ThemeMode) {
        self.theme.set(mode);
        self.persist_prefs();
    }

    pub(crate) fn queue_first_input(&self, key: String, agent: String, body: String) -> bool {
        !self.quitting.get_untracked()
            && self.bridge.with(|b| {
                b.as_ref()
                    .is_some_and(|bridge| bridge.try_send(Intent::FirstInput { key, agent, body }))
            })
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
                    writes: Vec::new(),
                    managed: false,
                    ephemeral: false,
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

    /// Pick a project directory via the native macOS folder sheet, then bind
    /// and enter its workspace immediately (launching the host lazily on first prompt).
    pub fn pick_project(&self) {
        self.pick_project_for(ProjectAction::Select);
    }

    pub(crate) fn pick_project_for(&self, action: ProjectAction) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let mut dialog = OpenDialog::folders();
                let (title, label) = match action {
                    ProjectAction::Select => ("Open project in Alan", "Select"),
                    ProjectAction::NewInstance => ("Start an independent Alan instance", "Start"),
                };
                dialog.title = Some(title.into());
                dialog.button_label = Some(label.into());
                if let Ok(Some(mut paths)) = pick_paths(dialog).await
                    && let Some(dir) = paths.pop()
                {
                    store.bind_project_for(dir, action);
                }
            }));
        });
    }

    /// Explicitly bind `project_dir` and enter its focused launchpad without a blocking modal.
    ///
    /// Always restores the explicit System Store binding first, then reuses any existing live
    /// instance for that directory instead of returning early without a binding.
    pub fn bind_and_select_project(&self, project_dir: PathBuf) {
        self.bind_project_for(project_dir, ProjectAction::Select);
    }

    fn bind_project_for(&self, project_dir: PathBuf, action: ProjectAction) {
        let store = *self;
        self.settings_open.set(false);
        self.stage_tab.set(StageTab::Conversation);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let dir = project_dir.clone();
                let res = blocking(move || crate::cli_bridge::bind_project_sync(&dir, None)).await;
                match res {
                    Ok(Ok(record)) => {
                        let name = record.display_name();
                        let pk = record.project_key.clone();
                        let root = record.canonical_root_path.clone();
                        store.projects.update(|list| {
                            upsert_bound_project_in(list, record.clone());
                        });
                        if matches!(action, ProjectAction::NewInstance) {
                            // Use the canonical result of this binding even if focus
                            // changed while the folder sheet or CLI was running.
                            store.launch_independent_in(root, None);
                            store.refresh_projects();
                            return;
                        }
                        store.select_project(&pk);
                        store.refresh_projects();
                        store.toast.set(Some((format!("Opened {name}"), true)));
                    }
                    Ok(Err(err)) => {
                        store.toast.set(Some((format!("{err:#}"), false)));
                    }
                    Err(err) => {
                        store.toast.set(Some((format!("{err}"), false)));
                    }
                }
            }));
        });
    }

    /// Remove a bound project from the System Store and sidebar without deleting workspace files.
    pub fn unbind_project(&self, project_key: String, display_name: String) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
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
                                    .focused()
                                    .and_then(|i| i.project_dir)
                                    .is_some_and(|d| same_dir(&d, &dir))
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
            }));
        });
    }

    /// Return to the Landing view while keeping active background/terminal sessions intact.
    pub fn go_home(&self) {
        self.leave_blank();
        self.settings_open.set(false);
        self.selected_project.set(None);
        self.focus.set(None);
        self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
        self.stage_tab.set(StageTab::Conversation);
        self.persist_prefs();
    }

    pub fn is_starting_project(&self, dir: &Path) -> bool {
        self.waking_projects
            .with(|set| set.iter().any(|p| same_dir(p, dir)))
    }

    pub fn is_starting_selected_project(&self) -> bool {
        self.focused_project()
            .is_some_and(|p| self.is_starting_project(&p.canonical_root_path))
    }

    /// Launch an isolated `alan host serve` child process for `project_dir`.
    pub fn open_project(&self, project_dir: PathBuf, mode: LaunchMode, posture: Posture) {
        self.open_project_with_grants(project_dir, mode, posture, Vec::new());
    }

    /// Launch `alan host serve` with pending `MountChip` grants saved & passed via `--grant <id>`.
    pub fn open_project_with_grants(
        &self,
        project_dir: PathBuf,
        mode: LaunchMode,
        posture: Posture,
        mounts: Vec<MountChip>,
    ) {
        self.spawn_project_host(project_dir, mode, posture, mounts, false);
    }

    fn spawn_project_host(
        &self,
        project_dir: PathBuf,
        mode: LaunchMode,
        posture: Posture,
        mounts: Vec<MountChip>,
        scratchpad: bool,
    ) {
        if self.quitting.get_untracked() {
            return;
        }
        if mode == LaunchMode::Fresh && !scratchpad && self.has_project_boot(&project_dir) {
            self.choose_project_boot(&project_dir);
            return;
        }
        let mut started_new = false;
        self.waking_projects.update(|set| {
            started_new = mark_waking(set, &project_dir);
        });
        if !started_new {
            return;
        }
        let draft_key = self.projects.with_untracked(|list| {
            list.iter()
                .find(|p| p.canonical_root_path == project_dir)
                .map(|p| p.project_key.clone())
        });
        let store = *self;
        let label = if scratchpad {
            "Quick Chat".to_string()
        } else {
            crate::host_runner::project_label(&project_dir)
        };
        self.settings_open.set(false);
        self.toast.set(Some((format!("Starting {label}…"), true)));
        Owner::detached().run(move || {
            drop(spawn(async move {
                let dir = project_dir.clone();
                let booted = blocking(move || -> anyhow::Result<(ManagedHost, Vec<MountChip>)> {
                    if mode != LaunchMode::Ephemeral {
                        let _ = crate::cli_bridge::bind_project_sync(&dir, None);
                    }
                    let mut resolved_chips = Vec::with_capacity(mounts.len());
                    let mut grant_ids = Vec::with_capacity(mounts.len());
                    for mut chip in mounts {
                        if let (Some(id), Some(_)) = (&chip.grant_id, &chip.namespace_path) {
                            grant_ids.push(id.clone());
                            resolved_chips.push(chip);
                        } else {
                            let id = canonical_grant_id_for_path(&chip.path);
                            let saved = save_host_grant_sync(&id, &chip.path, chip.read_write)?;
                            grant_ids.push(saved.id.clone());
                            chip.grant_id = Some(saved.id);
                            chip.namespace_path = Some(saved.namespace_path);
                            resolved_chips.push(chip);
                        }
                    }
                    let host = ManagedHost::spawn_with_grants(&dir, mode, posture, &grant_ids)?;
                    Ok((host, resolved_chips))
                })
                .await;
                store.waking_projects.update(|set| {
                    clear_waking(set, &project_dir);
                });
                match booted {
                    Ok(Ok((host, resolved_chips))) => {
                        if !resolved_chips.is_empty() {
                            store.pending_start_prompts.with(|map| {
                                update_queued_mount_grants(map, &project_dir, &resolved_chips);
                            });
                            store.refresh_host_grants();
                        }
                        let inputs = store
                            .pending_start_prompts
                            .with(|map| take_start_prompts(map, &project_dir));
                        if !inputs.is_empty() {
                            store.awaiting_root.with(|pending| {
                                pending.insert(
                                    host.candidate.status.boot_id.clone(),
                                    BoundPrompts {
                                        project: draft_key,
                                        root: host.root_agent.clone(),
                                        inputs,
                                    },
                                );
                            });
                        }
                        store.attach_managed_with_options(
                            host,
                            mode == LaunchMode::Ephemeral,
                            scratchpad,
                        );
                        if mode != LaunchMode::Ephemeral {
                            store.refresh_projects();
                        }
                    }
                    Ok(Err(err)) => {
                        store.handle_open_failure(&project_dir, draft_key, format!("{err:#}"))
                    }
                    Err(err) => {
                        store.handle_open_failure(&project_dir, draft_key, format!("{err}"))
                    }
                }
                store.finish_shutdown();
            }));
        });
    }

    /// Launch an ephemeral (`--ephemeral`) Scratchpad instance.
    pub fn open_scratchpad(&self) {
        if let Some(existing) = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.is_scratchpad()).cloned())
        {
            self.select_instance(existing.key());
            return;
        }
        let scratch_dir = std::env::temp_dir().join(format!("alan-scratch-{}", std::process::id()));
        if let Err(err) = std::fs::create_dir_all(&scratch_dir) {
            self.toast
                .set(Some((format!("Quick Chat failed: {err}"), false)));
            return;
        }
        let posture = self.default_posture.get_untracked();
        self.spawn_project_host(
            scratch_dir,
            LaunchMode::Ephemeral,
            posture,
            Vec::new(),
            true,
        );
    }

    fn handle_open_failure(&self, dir: &Path, project: Option<String>, err: String) {
        let inputs = self
            .pending_start_prompts
            .with(|map| map.remove(dir).unwrap_or_default());
        self.restore_launch(project, inputs);
        self.toast
            .set(Some((format!("Start failed: {err}"), false)));
    }

    fn restore_launch(&self, project: Option<String>, inputs: Vec<PendingStartPrompt>) {
        if let Some(project) = project {
            for (body, _, mounts) in inputs {
                self.restore_draft(
                    crate::desktop::Target::Project(project.clone()),
                    body,
                    mounts,
                );
            }
        }
    }

    fn release_start_prompts(&self, key: &str, active: Option<&str>) {
        let Some(pending) = self.awaiting_root.with(|map| map.remove(key)) else {
            return;
        };
        if active == Some(&pending.root) {
            for (body, steer, mounts) in pending.inputs {
                self.send(Intent::Submit {
                    key: key.to_owned(),
                    agent: pending.root.clone(),
                    body,
                    steer,
                    mounts,
                });
            }
        } else {
            self.restore_launch(pending.project, pending.inputs);
            self.toast.set(Some((
                "Start target changed. Input withheld.".into(),
                false,
            )));
        }
    }

    pub(crate) fn attach_managed_with_options(
        &self,
        host: ManagedHost,
        ephemeral: bool,
        scratchpad: bool,
    ) {
        if self.quitting.get_untracked() {
            self.drain_resources(vec![], vec![host]);
            return;
        }
        let candidate = host.candidate.clone();
        let key = candidate.status.boot_id.clone();
        let (name, dir) =
            managed_instance_metadata(&host.project_name, &host.project_dir, scratchpad);
        let posture = host.posture.clone();
        self.managed_hosts.with(|map| {
            map.insert(key.clone(), host);
        });
        self.candidates
            .update(|list| list.retain(|c| c.status.boot_id != key));
        let mut attach_epoch = None;
        let mut already_live = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                existing.managed = true;
                existing.ephemeral = ephemeral;
                existing.project_dir = dir;
                existing.project_name = Some(name.clone());
                existing.posture = posture;
                if matches!(existing.link, Link::Lost(_)) {
                    attach_epoch = Some(existing.begin_reattach());
                } else if existing.link == Link::Live {
                    already_live = Some(existing.agent_path());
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
                    writes: Vec::new(),
                    managed: true,
                    ephemeral,
                    project_name: Some(name.clone()),
                    project_dir: dir,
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
        if let Some(agent) = already_live {
            self.release_start_prompts(&key, Some(&agent));
        }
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
    pub(super) fn detach(&self, key: &str) {
        self.release_start_prompts(key, None);
        self.remove_boot(key);
        self.receipts
            .update(|items| items.retain(|r| r.boot != key));
        self.send(Intent::Detach(key.to_string()));
        let mounts = self
            .reified_mounts
            .with(|map| map.remove(key))
            .into_iter()
            .collect();
        self.mounted_paths.update(|m| {
            m.remove(key);
        });
        let hosts = self
            .managed_hosts
            .with(|map| map.remove(key))
            .into_iter()
            .collect();
        self.drain_resources(mounts, hosts);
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

    pub(crate) fn quit_now(&self) {
        if self.quitting.get_untracked() {
            return;
        }
        self.quitting.set(true);
        self.confirm_quit.set(false);
        crate::control_ipc::shutdown_control_servers();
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
        self.drain_resources(mounts, hosts);
        self.finish_shutdown();
    }

    fn drain_resources(&self, mounts: Vec<ReifiedMount>, hosts: Vec<ManagedHost>) {
        if mounts.is_empty() && hosts.is_empty() {
            return;
        }
        let store = *self;
        self.stopping.update(|count| *count += 1);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let result =
                    blocking(move || crate::host_runner::shutdown_all(mounts, hosts)).await;
                let errors = result.unwrap_or_else(|_| vec!["Shutdown worker failed".into()]);
                if !errors.is_empty() {
                    store
                        .stop_failures
                        .update(|failures| failures.extend(errors));
                }
                store.stopping.update(|count| *count -= 1);
                store.finish_shutdown();
            }));
        });
    }

    pub(crate) fn shutdown_pending(&self) -> bool {
        self.stopping.get() > 0
            || !self.waking_projects.with(HashSet::is_empty)
            || !self.mounting.with(HashSet::is_empty)
    }

    pub(crate) fn finish_shutdown(&self) {
        if self.quitting.get_untracked()
            && !self.shutdown_pending()
            && self.stop_failures.with_untracked(Vec::is_empty)
        {
            nsh_core::element::desktop::quit();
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

    pub(crate) fn has_project_boot(&self, dir: &Path) -> bool {
        self.instances
            .with(|list| list.iter().any(|i| i.belongs_to(dir)))
    }

    fn project_boot(&self, dir: &Path) -> Option<Instance> {
        let focus = self.focus.get();
        self.instances.with(|list| {
            list.iter()
                .find(|i| Some(i.key()) == focus.as_deref() && i.belongs_to(dir))
                .or_else(|| primary_instance_for_dir(list, dir))
                .cloned()
        })
    }

    pub fn instance_for_project(&self, project: &ProjectRecordDto) -> Option<Instance> {
        self.project_boot(&project.canonical_root_path)
    }

    fn choose_project_boot(&self, dir: &Path) {
        if let Some(inst) = self.project_boot(dir) {
            self.select_instance(inst.key());
        } else {
            self.choosing_boot.set(Some(dir.to_owned()));
            self.quick("");
        }
    }

    pub fn select_project(&self, project_key: &str) {
        let Some(project) = self
            .projects
            .with_untracked(|list| list.iter().find(|p| p.project_key == project_key).cloned())
        else {
            return;
        };
        self.settings_open.set(false);
        if self.has_project_boot(&project.canonical_root_path) {
            self.choose_project_boot(&project.canonical_root_path);
            if self.choosing_boot.get_untracked().is_none() {
                self.persist_prefs();
            }
            return;
        }
        self.selected_project.set(Some(project_key.to_string()));
        self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
        self.focus.set(None);
        self.refresh_project_inbox(project.canonical_root_path);
        self.persist_prefs();
    }

    pub(crate) fn matched_project_for_instance(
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
        self.bind_instance(key);
        self.reveal_bound_agent();
    }

    pub(crate) fn bind_instance(&self, key: &str) {
        self.settings_open.set(false);
        self.focus.set(Some(key.to_string()));
        self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
        if let Some(p) = self.matched_project_for_instance(key) {
            self.selected_project.set(Some(p.project_key));
            self.refresh_project_inbox(p.canonical_root_path);
        } else {
            self.selected_project.set(None);
        }
    }

    pub fn open_drawer(&self, tab: DrawerTab) {
        self.drawer_tab.set(tab);
        self.drawer_open.set(true);
        match tab {
            DrawerTab::Mnt => {
                if let Some(p) = self.focused_project() {
                    self.refresh_project_inbox(p.canonical_root_path);
                }
            }
            DrawerTab::Usage => {}
            DrawerTab::Fs => {
                if self.focused().is_some() && self.fs_entries.with_untracked(Vec::is_empty) {
                    let p = self.fs_path.get_untracked();
                    self.browse_fs(p);
                }
            }
        }
    }

    pub fn toggle_drawer(&self) {
        let next = !self.drawer_open.get_untracked();
        if next {
            let tab = self.drawer_tab.get_untracked();
            self.open_drawer(tab);
        } else {
            self.drawer_open.set(false);
        }
    }

    pub fn close_drawer(&self) {
        self.drawer_open.set(false);
    }

    pub fn toggle_drawer_pin(&self) {
        let next = !self.drawer_pinned.get_untracked();
        self.drawer_pinned.set(next);
        if next && !self.drawer_open.get_untracked() {
            let tab = self.drawer_tab.get_untracked();
            self.open_drawer(tab);
        }
    }

    pub fn set_open_prompt(&self, prompt: Option<(PathBuf, LaunchMode, Posture)>) {
        self.open_prompt_open.set(prompt.is_some());
        self.open_prompt.set(prompt);
    }

    pub fn close_open_prompt(&self) {
        self.set_open_prompt(None);
    }

    pub fn open_rack_bay(&self) {
        self.rack_bay_open.set(true);
    }

    pub fn close_rack_bay(&self) {
        self.rack_bay_open.set(false);
    }

    pub fn toggle_rack_bay(&self) {
        self.rack_bay_open.update(|open| *open = !*open);
    }

    pub fn toggle_sidebar(&self) {
        self.sidebar_open.update(|open| *open = !*open);
    }

    /// Whether `project_key`'s sidebar row is the active selection (unstarted with
    /// `selected_project == project_key`, or focused on that project's primary instance).
    pub fn is_project_row_active(&self, project_key: &str) -> bool {
        if let Some(inst) = self.focused() {
            let project = self
                .projects
                .with(|ps| ps.iter().find(|p| p.project_key == project_key).cloned());
            return project.is_some_and(|p| {
                self.instance_for_project(&p)
                    .is_some_and(|primary| primary.key() == inst.key())
            });
        }
        self.selected_project.get().as_deref() == Some(project_key)
    }

    /// Sidebar project click: selects another project (expanded), or toggles the agent list of
    /// the already-selected one.
    pub fn select_project_from_rack(&self, project_key: &str) {
        let active_key = self
            .is_project_row_active(project_key)
            .then_some(project_key);
        let (should_select, next_open) = sidebar_selection_transition(
            active_key,
            project_key,
            self.rack_bay_open.get_untracked(),
        );
        if should_select {
            self.select_project(project_key);
        }
        self.rack_bay_open.set(next_open);
    }

    pub fn focus_agent_from_bay(&self, key: &str, agent: String) {
        self.focus_agent(key, agent);
    }

    fn saved_grant_for_path(&self, path: &Path, rw: bool) -> (Option<String>, Option<String>) {
        self.saved_grants.with_untracked(|grants| {
            grants
                .iter()
                .find(|g| {
                    !g.revoked && same_dir(&g.canonical_path, path) && g.is_read_write() == rw
                })
                .map(|g| (Some(g.id.clone()), Some(g.namespace_path.clone())))
                .unwrap_or((None, None))
        })
    }

    pub fn add_mount_chip(&self, path: PathBuf, rw: bool) {
        let label = path.display().to_string();
        let (grant_id, namespace_path) = self.saved_grant_for_path(&path, rw);
        self.mount_chips.update(|chips| {
            add_mount_chip_in(chips, path, rw, grant_id, namespace_path);
        });
        self.recent_mount_grants
            .update(|recent| record_recent_mount_in(recent, label));
    }

    pub fn toggle_mount_chip_rw(&self, path: &Path) {
        let next_rw = self.mount_chips.with_untracked(|chips| {
            chips
                .iter()
                .find(|c| same_dir(&c.path, path))
                .map(|c| !c.read_write)
                .unwrap_or(false)
        });
        let (grant_id, namespace_path) = self.saved_grant_for_path(path, next_rw);
        self.mount_chips.update(|chips| {
            toggle_mount_chip_rw_in(chips, path, grant_id, namespace_path);
        });
    }

    pub fn remove_mount_chip(&self, path: &Path) {
        self.mount_chips
            .update(|chips| remove_mount_chip_in(chips, path));
    }

    pub fn build_mount_chips(&self, specs: &[(PathBuf, bool)]) -> Vec<MountChip> {
        specs
            .iter()
            .map(|(path, rw)| {
                let (grant_id, namespace_path) = self.saved_grant_for_path(path, *rw);
                MountChip {
                    path: path.clone(),
                    read_write: *rw,
                    grant_id,
                    namespace_path,
                }
            })
            .collect()
    }

    pub fn set_mount_chip_rw(&self, path: &Path, rw: bool) -> bool {
        let found = self
            .mount_chips
            .with_untracked(|chips| chips.iter().any(|c| same_dir(&c.path, path)));
        if !found {
            return false;
        }
        let (grant_id, namespace_path) = self.saved_grant_for_path(path, rw);
        self.mount_chips.update(|chips| {
            if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, path)) {
                existing.read_write = rw;
                existing.grant_id = grant_id;
                existing.namespace_path = namespace_path;
            }
        });
        true
    }

    pub fn remove_mount_chip_exact(&self, path: &Path) -> bool {
        let found = self
            .mount_chips
            .with_untracked(|chips| chips.iter().any(|c| same_dir(&c.path, path)));
        if !found {
            return false;
        }
        self.remove_mount_chip(path);
        true
    }

    pub fn clear_mount_chips(&self) {
        self.mount_chips.update(Vec::clear);
    }

    pub fn open_mount_picker(&self) {
        self.palette_open.set(false);
        self.mount_picker_query.set(String::new());
        self.mount_picker_open.set(true);
        self.refresh_host_grants();
    }

    pub fn close_mount_picker(&self) {
        self.mount_picker_open.set(false);
        self.mount_picker_query.set(String::new());
    }

    pub fn toggle_mount_picker(&self) {
        if self.mount_picker_open.get_untracked() {
            self.close_mount_picker();
        } else {
            self.open_mount_picker();
        }
    }

    pub fn start_selected_project(&self) {
        let Some(p) = self.focused_project() else {
            return;
        };
        if self.has_project_boot(&p.canonical_root_path) {
            self.choose_project_boot(&p.canonical_root_path);
            return;
        }
        let mode = self.default_mode.get_untracked();
        let posture = self.default_posture.get_untracked();
        self.open_project(p.canonical_root_path, mode, posture);
    }

    pub fn submit(&self, steer: bool) {
        if self.quitting.get_untracked() {
            return;
        }
        let body = self.draft.get_untracked();
        match evaluate_draft_submit(&body) {
            DraftSubmitGate::IgnoreEmpty => return,
            DraftSubmitGate::Reject(msg) => {
                self.toast.set(Some((msg, false)));
                return;
            }
            DraftSubmitGate::Proceed => {}
        }
        let mounts = self.mount_chips.get_untracked();
        if let Some(instance) = self.focused() {
            if instance.snap_current() && instance.snap.child_issue.is_some() {
                self.toast
                    .set(Some(("Agent unavailable. Draft preserved.".into(), false)));
                return;
            }
            if instance.link != Link::Live {
                self.toast.set(Some((
                    "Cannot send while disconnected; draft preserved".into(),
                    false,
                )));
                return;
            }
            if !mounts.is_empty()
                && instance.snap_current()
                && let Some(msg) = crate::worker::validate_mount_target(
                    &instance.agent_path(),
                    Some(&instance.snap.root_agent),
                    &mounts,
                )
            {
                self.toast.set(Some((msg, false)));
                return;
            }
            let key = instance.key().to_string();
            self.send(Intent::Submit {
                agent: instance.agent_path(),
                key,
                body,
                steer,
                mounts,
            });
            self.draft.set(String::new());
            self.mount_chips.set(Vec::new());
            return;
        }
        if let Some(project) = self.focused_project() {
            if let Err(message) = self.start_with_input(&project, body, steer, mounts) {
                self.toast.set(Some((message, false)));
                return;
            }
            self.draft.set(String::new());
            self.mount_chips.set(Vec::new());
            return;
        }
        self.toast.set(Some((
            "Select or open a project before sending".into(),
            false,
        )));
    }

    fn live_instance_for_agent(&self, key: &str, agent: &str) -> Result<Instance, String> {
        let inst = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.key() == key).cloned())
            .ok_or_else(|| format!("instance `{key}` is no longer active"))?;
        if inst.link != Link::Live {
            return Err(format!("instance `{key}` is disconnected"));
        }
        if inst.snap_current() && inst.snap.child_issue.is_some() {
            return Err("Agent unavailable".into());
        }
        if inst.agent_path() != agent {
            return Err(format!(
                "active agent changed for `{key}` (expected `{agent}`, active `{}`)",
                inst.agent_path()
            ));
        }
        if !inst.snap_current() {
            return Err(format!(
                "snapshot for `{agent}` on `{key}` is stale during agent switch; retry once settled"
            ));
        }
        Ok(inst)
    }

    pub fn submit_confirmed(
        &self,
        target: ConfirmedSubmitTarget,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    ) -> Result<(), String> {
        if self.quitting.get_untracked() {
            return Err("Alan is stopping".into());
        }
        match evaluate_draft_submit(&body) {
            DraftSubmitGate::IgnoreEmpty => return Err("composer prompt cannot be empty".into()),
            DraftSubmitGate::Reject(msg) => return Err(msg),
            DraftSubmitGate::Proceed => {}
        }
        match target {
            ConfirmedSubmitTarget::Instance {
                instance_key,
                agent,
            } => {
                let inst = self.live_instance_for_agent(&instance_key, &agent)?;
                if !mounts.is_empty()
                    && inst.snap_current()
                    && let Some(msg) = crate::worker::validate_mount_target(
                        &inst.agent_path(),
                        Some(&inst.snap.root_agent),
                        &mounts,
                    )
                {
                    return Err(msg);
                }
                self.send(Intent::Submit {
                    agent,
                    key: instance_key,
                    body,
                    steer,
                    mounts,
                });
                Ok(())
            }
            ConfirmedSubmitTarget::Project { project_key } => {
                let project = self
                    .projects
                    .with_untracked(|list| {
                        list.iter().find(|p| p.project_key == project_key).cloned()
                    })
                    .ok_or_else(|| format!("project `{project_key}` not found"))?;
                if self.has_project_boot(&project.canonical_root_path) {
                    return Err(format!(
                        "project `{project_key}` already has an active instance; specify `instance_key` and `agent`"
                    ));
                }
                self.start_with_input(&project, body, steer, mounts)
            }
        }
    }

    fn start_with_input(
        &self,
        project: &ProjectRecordDto,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    ) -> Result<(), String> {
        let dir = &project.canonical_root_path;
        if self.has_project_boot(dir) {
            return Err("Select the running instance before sending".into());
        }
        if self.is_starting_project(dir)
            && !self.pending_start_prompts.with(|m| m.contains_key(dir))
        {
            return Err("A separate instance is starting. Select it before sending".into());
        }
        self.pending_start_prompts
            .with(|m| enqueue_start_prompt(m, dir, body, steer, mounts.clone()));
        self.open_project_with_grants(
            dir.clone(),
            self.default_mode.get_untracked(),
            self.default_posture.get_untracked(),
            mounts,
        );
        Ok(())
    }

    pub fn respond(&self, attention: &Attention, answer: &str) {
        if self.instances.with_untracked(|list| {
            list.iter()
                .any(|i| i.key() == attention.key && i.agent_path() != attention.agent)
        }) {
            self.jump_to_yield(attention);
        }
        self.send(Intent::Respond {
            key: attention.key.clone(),
            agent: attention.agent.clone(),
            request_id: attention.request.id.clone(),
            bytes: attention.request.response_bytes(answer),
        });
        self.answer_draft.set(String::new());
    }

    fn focused_control(&self, operation: impl FnOnce(&Snapshot) -> Control) {
        let Some(instance) = self.focused() else {
            return;
        };
        if !instance.snap_current() || instance.link != Link::Live {
            self.toast
                .set(Some(("Waiting for the selected Agent".into(), false)));
            return;
        }
        self.send(Intent::Control {
            key: instance.key().to_owned(),
            agent: instance.agent_path(),
            operation: operation(&instance.snap),
        });
    }

    pub fn interrupt(&self) {
        self.focused_control(|_| Control::Interrupt);
    }

    pub fn continue_queue(&self) {
        self.focused_control(|_| Control::ContinueQueue);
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
            self.bind_instance(key);
        } else {
            self.settings_open.set(false);
        }
        let mut next_epoch = None;
        self.edit(key, |i| next_epoch = i.select_agent(agent.clone()));
        self.reveal_bound_agent();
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
        self.rollback_to_turns(turns);
    }

    pub fn rollback_to_turns(&self, turns: usize) {
        if turns == 0 {
            self.toast
                .set(Some(("Already at the latest checkpoint".into(), true)));
            return;
        }
        self.focused_control(|snap| Control::Rollback {
            turns,
            tape: snap.tape_hash,
        });
    }

    pub fn rollback_to_frame(&self, frame_index: usize) {
        let Some(inst) = self.focused() else {
            return;
        };
        if !inst.snap_current() {
            self.toast.set(Some((
                "Waiting for selected agent tape snapshot…".into(),
                false,
            )));
            return;
        }
        let Some(turns) = turns_to_rollback_to_frame(&inst.snap.tape_frames, frame_index) else {
            self.toast.set(Some((
                "No later turns to roll back from this frame".into(),
                true,
            )));
            return;
        };
        self.rollback_to_turns(turns);
    }

    pub(crate) fn confirm_tape(
        &self,
        key: &str,
        agent: &str,
        revision: &str,
    ) -> Result<(), String> {
        let inst = self.live_instance_for_agent(key, agent)?;
        if self.focus.get_untracked().as_deref() != Some(key)
            || self.stage_obscured()
            || !agent
                .strip_prefix("/agent/")
                .is_some_and(|pid| pid.parse::<u64>().is_ok())
            || revision != format!("{:016x}", inst.snap.tape_hash)
        {
            return Err("stale rollback target or Tape revision".into());
        }
        Ok(())
    }

    pub fn rollback_instance_turns(
        &self,
        key: &str,
        agent: &str,
        turns: usize,
    ) -> Result<(), String> {
        if turns == 0 {
            return Err("rollback turns must be at least 1".into());
        }
        let inst = self.live_instance_for_agent(key, agent)?;
        self.send(Intent::Control {
            key: key.to_string(),
            agent: agent.to_string(),
            operation: Control::Rollback {
                turns,
                tape: inst.snap.tape_hash,
            },
        });
        Ok(())
    }

    pub fn rollback_instance_frame(
        &self,
        key: &str,
        agent: &str,
        frame_index: usize,
    ) -> Result<(), String> {
        let inst = self.live_instance_for_agent(key, agent)?;
        let turns = turns_to_rollback_to_frame(&inst.snap.tape_frames, frame_index)
            .ok_or_else(|| format!("no later turns to roll back from frame {frame_index}"))?;
        self.send(Intent::Control {
            key: key.to_string(),
            agent: agent.to_string(),
            operation: Control::Rollback {
                turns,
                tape: inst.snap.tape_hash,
            },
        });
        Ok(())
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
        if self.quitting.get_untracked() || self.mounting.with_untracked(|m| m.contains(key)) {
            return;
        }
        if let Some(mount) = self.reified_mounts.with(|map| map.remove(key)) {
            self.mounted_paths.update(|m| {
                m.remove(key);
            });
            self.toast
                .set(Some(("Unmounting Finder view…".into(), true)));
            self.drain_resources(vec![mount], vec![]);
            return;
        }
        let Some(instance) = self
            .instances
            .with_untracked(|l| l.iter().find(|i| i.key() == key).cloned())
        else {
            return;
        };
        self.mounting.update(|m| {
            m.insert(key.to_owned());
        });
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
                store.mounting.update(|m| {
                    m.remove(&k);
                });
                match mounted {
                    Ok(Ok(mount))
                        if store.quitting.get_untracked()
                            || !store
                                .instances
                                .with_untracked(|list| list.iter().any(|i| i.key() == k)) =>
                    {
                        store.drain_resources(vec![mount], vec![]);
                    }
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
                store.finish_shutdown();
            }));
        });
    }

    pub fn copy_attach(&self) {
        if let Some(command) = self.focused().and_then(|i| i.attach_command()) {
            drop(set_clipboard_text(command));
            self.toast
                .set(Some(("Copied alan attach command".into(), true)));
        } else {
            self.toast.set(Some((
                "Select a live Agent to copy its attach command.".into(),
                false,
            )));
        }
    }

    pub fn open_in_editor(&self) {
        let dir = self
            .focused()
            .and_then(|i| i.project_dir)
            .or_else(|| self.focused_project().map(|p| p.canonical_root_path));
        let Some(dir) = dir else {
            self.toast
                .set(Some(("No project folder selected to open".into(), false)));
            return;
        };
        drop(reveal_path(dir.clone()));
        self.toast
            .set(Some((format!("Opened {}", dir.display()), true)));
    }

    /// Pending decisions across attached instances, grouped by instance.
    pub fn attention(&self) -> Vec<Attention> {
        self.instances.with(|list| collect_attention(list))
    }

    fn yield_at_offset(&self, offset: isize) -> Option<(usize, usize, Attention)> {
        let list = self.attention();
        let len = list.len();
        if len == 0 {
            return None;
        }
        let current = self
            .yield_selection
            .with(|selected| {
                selected
                    .as_ref()
                    .and_then(|id| list.iter().position(|a| a.identity() == *id))
            })
            .unwrap_or(0);
        let idx = (current as isize + offset).rem_euclid(len as isize) as usize;
        list.into_iter().nth(idx).map(|att| (idx, len, att))
    }

    pub fn current_yield(&self) -> Option<(usize, usize, Attention)> {
        self.yield_at_offset(0)
    }

    fn select_yield(&self, attention: &Attention) {
        let id = attention.identity();
        if self.yield_selection.get_untracked().as_ref() != Some(&id) {
            self.yield_selection.set(Some(id));
            self.answer_draft.set(String::new());
        }
    }

    pub fn next_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(1) {
            self.select_yield(&att);
        }
    }

    pub fn prev_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(-1) {
            self.select_yield(&att);
        }
    }

    pub fn jump_to_yield(&self, attention: &Attention) {
        self.select_yield(attention);
        self.settings_open.set(false);
        self.mount_picker_open.set(false);
        self.palette_open.set(false);
        self.open_agent(attention.key.clone(), attention.agent.clone(), false);
    }

    pub fn cycle_and_jump_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(1) {
            self.jump_to_yield(&att);
        }
    }

    fn apply(&self, update: Update) {
        match update {
            Update::Attaching { key, epoch } => self.edit(&key, |i| i.apply_attaching(epoch)),
            Update::Live { key, agent, epoch } => {
                let mut accepted = false;
                self.edit(&key, |i| accepted = i.apply_live(agent.clone(), epoch));
                if accepted {
                    self.release_start_prompts(&key, Some(&agent));
                }
                if accepted
                    && self.drawer_tab.get_untracked() == DrawerTab::Fs
                    && self.drawer_open.get_untracked()
                    && self.focus.get_untracked().as_deref() == Some(key.as_str())
                {
                    let path = self.fs_path.get_untracked();
                    self.send(Intent::Browse { key, path });
                }
            }
            Update::Peers {
                key,
                epoch,
                agent,
                peers,
                observed,
            } => self.edit(&key, |i| {
                if i.focus_epoch == epoch && i.agent_path() == agent && i.link == Link::Live {
                    i.snap.peers_observed = observed;
                    if observed.is_some() {
                        i.snap.peers = peers;
                    } else {
                        for peer in peers {
                            i.snap.peers.retain(|old| old.path != peer.path);
                            i.snap.peers.push(peer);
                        }
                    }
                }
            }),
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
            Update::Lost { key, reason } => {
                self.edit(&key, |i| i.link = Link::Lost(reason));
                self.release_start_prompts(&key, None);
            }
            Update::Detached(_) => {}
            Update::CreationFailed { request, message } => {
                self.desktop.failed_creations.update(|list| {
                    if !list.contains(&request) {
                        list.push(request);
                    }
                });
                self.toast.set(Some((
                    format!("New Agent · {message} · Reopen New Agent to edit"),
                    false,
                )));
            }
            Update::ChildInputEnded {
                key,
                agent,
                id,
                status,
            } => {
                if !self
                    .instances
                    .with_untracked(|l| l.iter().any(|i| i.key() == key))
                {
                    return;
                }
                self.edit(&key, |i| {
                    i.writes.retain(|w| w.id != id || w.agent != agent)
                });
                let ok = status == alan_agent_protocol::UiInputStatus::Completed;
                let receipt = crate::submissions::ChildReceipt {
                    boot: key,
                    agent,
                    id,
                    status,
                };
                if self
                    .focused()
                    .is_some_and(|i| i.key() == receipt.boot && i.agent_path() == receipt.agent)
                    && (!ok || self.toast.get_untracked().is_none())
                {
                    self.toast.set(Some((receipt.label(), ok)));
                }
                // Tape or a queue snapshot may already have retired the write hint.
                // Retain recent terminal evidence independently of focus and hints.
                self.receipts.update(|items| {
                    items.retain(|r| {
                        r.boot != receipt.boot || r.agent != receipt.agent || r.id != receipt.id
                    });
                    items.insert(0, receipt);
                    items.truncate(128);
                });
            }
            Update::InputWritten { key, write } => {
                let uncertain = write.uncertain;
                let id = write.id.clone();
                self.edit(&key, |i| {
                    i.writes
                        .retain(|w| w.agent != write.agent || w.id != write.id);
                    i.writes.push(write);
                });
                if uncertain {
                    self.toast.set(Some((
                        format!("Write unconfirmed · {id} · Check before retrying"),
                        false,
                    )));
                }
            }
            Update::Receipt { message, ok, .. } => self.toast.set(Some((message, ok))),
            Update::Namespace { key, seq, page } => self.apply_page(key, seq, page),
            Update::SubmitFailed {
                key,
                agent,
                body,
                mounts,
                message,
            } => {
                self.recover_prompt(key, agent, body, mounts);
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
        let start = out.len();
        for (path, requests) in std::iter::once((&instance.snap.agent, &instance.snap.requests))
            .chain(instance.snap.peers.iter().map(|p| (&p.path, &p.requests)))
        {
            let agent = path.clone();
            for request in requests {
                out.push(Attention {
                    key: instance.key().to_string(),
                    agent: agent.clone(),
                    instance_label: instance.label(),
                    source: format!("{agent}/requests/{}", request.id),
                    request: request.clone(),
                });
            }
        }
        // Keep cycling stable as the focused Agent trades places with a peer.
        out[start..].sort_by(|a, b| a.agent.cmp(&b.agent));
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

impl Instance {
    pub(crate) fn belongs_to(&self, dir: &Path) -> bool {
        self.project_dir
            .as_deref()
            .is_some_and(|path| same_dir(path, dir))
    }
}

/// A directory is sufficient only when it has one possible boot.
pub fn primary_instance_for_dir<'a>(instances: &'a [Instance], dir: &Path) -> Option<&'a Instance> {
    let mut matching = instances.iter().filter(|i| i.belongs_to(dir));
    let mut connected = matching
        .clone()
        .filter(|i| !matches!(i.link, Link::Lost(_)));
    if let Some(only) = connected.next() {
        return connected.next().is_none().then_some(only);
    }
    let only = matching.next()?;
    matching.next().is_none().then_some(only)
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

fn upsert_bound_project_in(list: &mut Vec<ProjectRecordDto>, bound: ProjectRecordDto) {
    if let Some(existing) = list.iter_mut().find(|p| p.project_key == bound.project_key) {
        existing.canonical_root_path = bound.canonical_root_path;
        if bound.grant_ref.is_some() {
            existing.grant_ref = bound.grant_ref;
        }
    } else {
        list.push(bound);
        list.sort_by(|a, b| a.canonical_root_path.cmp(&b.canonical_root_path));
    }
}

fn managed_instance_metadata(
    project_name: &str,
    project_dir: &Path,
    scratchpad: bool,
) -> (String, Option<PathBuf>) {
    if scratchpad {
        ("Quick Chat".to_string(), None)
    } else {
        (project_name.to_string(), Some(project_dir.to_path_buf()))
    }
}

fn should_sync_instance_for_focus(
    current_focus: Option<&str>,
    selected_project: Option<&str>,
    target_key: &str,
    expected_project: Option<&str>,
) -> bool {
    current_focus != Some(target_key) || selected_project != expected_project
}

type PendingStartPrompt = (String, bool, Vec<MountChip>);
struct BoundPrompts {
    project: Option<String>,
    root: String,
    inputs: Vec<PendingStartPrompt>,
}

fn enqueue_start_prompt(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
    body: String,
    steer: bool,
    mounts: Vec<MountChip>,
) {
    map.entry(dir.to_owned())
        .or_default()
        .push((body, steer, mounts));
}

fn take_start_prompts(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
) -> Vec<PendingStartPrompt> {
    map.remove(dir).unwrap_or_default()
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

fn update_queued_mount_grants(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
    resolved: &[MountChip],
) {
    let Some(queue) = map.get_mut(dir) else {
        return;
    };
    for (_, _, mounts) in queue {
        for chip in mounts {
            if let Some(found) = resolved
                .iter()
                .find(|r| same_dir(&r.path, &chip.path) && r.read_write == chip.read_write)
            {
                chip.grant_id = found.grant_id.clone();
                chip.namespace_path = found.namespace_path.clone();
            }
        }
    }
}

fn add_mount_chip_in(
    chips: &mut Vec<MountChip>,
    path: PathBuf,
    read_write: bool,
    grant_id: Option<String>,
    namespace_path: Option<String>,
) {
    if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, &path)) {
        existing.read_write = read_write;
        existing.grant_id = grant_id;
        existing.namespace_path = namespace_path;
    } else {
        chips.push(MountChip {
            path,
            read_write,
            grant_id,
            namespace_path,
        });
    }
}

fn toggle_mount_chip_rw_in(
    chips: &mut [MountChip],
    path: &Path,
    grant_id: Option<String>,
    namespace_path: Option<String>,
) {
    if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, path)) {
        existing.read_write = !existing.read_write;
        existing.grant_id = grant_id;
        existing.namespace_path = namespace_path;
    }
}

fn remove_mount_chip_in(chips: &mut Vec<MountChip>, path: &Path) {
    chips.retain(|c| !same_dir(&c.path, path));
}

fn record_recent_mount_in(recent: &mut Vec<String>, path: String) {
    if path.trim().is_empty() {
        return;
    }
    recent.retain(|existing| existing != &path);
    recent.insert(0, path);
    if recent.len() > 24 {
        recent.truncate(24);
    }
}

/// Returns `(should_select_project, next_agent_list_open)` for a sidebar project click.
fn sidebar_selection_transition(
    selected_project: Option<&str>,
    target_project: &str,
    open: bool,
) -> (bool, bool) {
    if selected_project == Some(target_project) {
        (false, !open)
    } else {
        (true, true)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DraftSubmitGate {
    IgnoreEmpty,
    Reject(String),
    Proceed,
}

fn evaluate_draft_submit(body: &str) -> DraftSubmitGate {
    if body.trim().is_empty() {
        return DraftSubmitGate::IgnoreEmpty;
    }
    match parse_submission_intent(body) {
        Ok(_) => DraftSubmitGate::Proceed,
        Err(msg) => DraftSubmitGate::Reject(msg.into()),
    }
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
            writes: Vec::new(),
            managed: false,
            ephemeral: false,
            project_name: None,
            project_dir: None,
            posture: String::new(),
        }
    }

    #[test]
    fn new_view_detaches_both_project_and_process_without_starting_work() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });
        let mut rx = harness.with_agent(move |_| {
            let (bridge, rx) = Bridge::recording();
            store.bridge.replace(Some(bridge));
            let mut child = instance("a", Link::Live, 0);
            child.snap.root_agent = "/agent/8".into();
            store.instances.set(vec![child]);
            store.focus.set(Some("a".into()));
            store.selected_project.set(Some("source".into()));
            rx
        });
        harness.with_agent(move |_| {
            assert_eq!(store.focus_view()["kind"], "agent");
            store.draft.set("child draft".into());
            store.new_view();
        });
        harness.with_agent(move |_| {
            assert_eq!(store.focus_view()["kind"], "blank");
            assert!(store.focused().is_none() && store.selected_project.get().is_none());
            assert!(store.draft.get().is_empty());
            assert!(rx.try_recv().is_err());
            store.step(-1);
        });
        harness.with_agent(move |_| assert_eq!(store.draft.get(), "child draft"));
    }

    #[test]
    fn late_child_completion_cannot_settle_or_notify_another_boot() {
        use crate::submissions::InputWrite;
        use alan_agent_protocol::UiInputStatus;
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let make = |boot| {
                let mut i = instance(boot, Link::Live, 0);
                for (agent, id) in [
                    ("/agent/7", "mine"),
                    ("/agent/7", "other"),
                    ("/agent/9", "mine"),
                ] {
                    i.writes
                        .push(InputWrite::from_result(agent, id.into(), Ok(())).unwrap());
                }
                i
            };
            store.instances.set(vec![make("old"), make("new")]);
            store.focus.set(Some("new".into()));
            let settle = |key: &str| {
                store.apply(Update::ChildInputEnded {
                    key: key.into(),
                    agent: "/agent/7".into(),
                    id: "mine".into(),
                    status: UiInputStatus::Cancelled,
                })
            };
            settle("old");
            assert!(store.toast.get().is_none());
            assert!(store.child_results("new", "/agent/7").is_empty());
            assert!(store.child_results("old", "/agent/9").is_empty());
            assert_eq!(
                store.child_results("old", "/agent/7"),
                ["/agent/7 · input cancelled · mine"]
            );
            // The original child can exit before the user returns.
            store.edit("old", |i| {
                i.snap.child_issue = Some(crate::client::ChildIssue::Exited);
                i.select_agent("/agent/9".into());
            });
            store.focus.set(Some("old".into()));
            store.apply(Update::ChildInputEnded {
                key: "old".into(),
                agent: "/agent/7".into(),
                id: "late".into(),
                status: UiInputStatus::Failed,
            });
            assert!(store.toast.get().is_none());
            store.edit("old", |i| {
                i.select_agent("/agent/7".into());
            });
            assert_eq!(
                store.child_results("old", "/agent/7"),
                [
                    "/agent/7 · input failed · late",
                    "/agent/7 · input cancelled · mine"
                ]
            );
            store.focus.set(Some("new".into()));
            assert_eq!(store.focused().unwrap().writes.len(), 3);
            let remaining = store.instances.get()[0].writes.clone();
            assert_eq!(remaining.len(), 2);
            assert_eq!(remaining[0].id, "other");
            assert_eq!(remaining[1].agent, "/agent/9");
            settle("new");
            let (message, ok) = store.toast.get().unwrap();
            assert!(!ok && message.contains("cancelled") && message.contains("mine"));
        });
    }

    #[test]
    fn terminal_handoff_requires_a_live_concrete_target() {
        let boot = "0b6c1d2e-0000-4000-8000-000000000001";
        let mut i = instance(boot, Link::Live, 0);
        assert!(i.attach_command().is_none());
        i.snap.processes.push(crate::model::ProcessNode {
            pid: 7,
            agent_path: "/agent/7".into(),
            parent_pid: None,
            status: "running".into(),
            isolation: String::new(),
            title: String::new(),
        });
        assert_eq!(
            i.attach_command().unwrap(),
            format!("alan attach --runtime-dir /tmp/alan-x --agent /agent/7 --boot-id {boot}")
        );
        i.snap.child_issue = Some(crate::client::ChildIssue::Unavailable);
        assert!(i.attach_command().is_none());
        i.snap.child_issue = None;
        i.agent = Some("/agent/9".into());
        assert!(i.attach_command().is_none());
        i.agent = Some("/agent/7".into());
        i.snap.processes[0].status = "exited".into();
        assert!(i.attach_command().is_none());
        i.snap.processes[0].status = "running".into();
        i.link = Link::Lost("disconnected".into());
        assert!(i.attach_command().is_none());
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
        assert_eq!(DrawerTab::default(), DrawerTab::Mnt);
        assert_eq!(ThemeMode::default(), ThemeMode::System);
        assert_eq!(SettingsTab::default(), SettingsTab::General);
        let dir = std::env::temp_dir();
        assert!(same_dir(&dir, &dir));
    }

    #[test]
    fn mount_chip_and_instance_badge_helpers_behave_cleanly() {
        let mut chips = Vec::new();
        let mut recent = Vec::new();
        let dir = std::env::temp_dir();

        add_mount_chip_in(
            &mut chips,
            dir.clone(),
            false,
            Some("g1".into()),
            Some("/mnt/g1".into()),
        );
        record_recent_mount_in(&mut recent, dir.display().to_string());
        assert_eq!(
            chips,
            vec![MountChip {
                path: dir.clone(),
                read_write: false,
                grant_id: Some("g1".into()),
                namespace_path: Some("/mnt/g1".into()),
            }]
        );
        toggle_mount_chip_rw_in(&mut chips, &dir, None, None);
        assert!(chips[0].read_write);
        assert!(chips[0].grant_id.is_none());
        add_mount_chip_in(&mut chips, dir.clone(), false, None, None);
        assert_eq!(chips.len(), 1);
        assert!(!chips[0].read_write);
        record_recent_mount_in(&mut recent, dir.display().to_string());
        assert_eq!(recent.len(), 1);
        remove_mount_chip_in(&mut chips, &dir);
        assert!(chips.is_empty());

        let mut tty_inst = instance("dddddddd-1", Link::Live, 0);
        tty_inst.snap.root_agent = "/agent/1".into();
        tty_inst.agent = Some("/agent/42".into());
        assert!(tty_inst.is_tty());
        assert_eq!(tty_inst.pid_badge().as_deref(), Some("#42"));
        tty_inst.managed = true;
        tty_inst.agent = Some("/agent/1".into());
        assert!(!tty_inst.is_tty());
        assert!(tty_inst.pid_badge().is_none());
    }

    #[test]
    fn only_the_launch_boot_and_original_root_can_consume_input() {
        use nsh_ui_sdk::AgentCoreHarness;
        let (mut harness, store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            (view(), store)
        });
        harness.with_agent(move |_| {
            let (bridge, mut rx) = Bridge::recording();
            store.bridge.replace(Some(bridge));
            let dir = PathBuf::from("/fixture/same");
            let make = |boot| {
                let mut i = instance(boot, Link::Attaching, 0);
                i.project_dir = Some(dir.clone());
                i.managed = true;
                i
            };
            store.instances.set(vec![make("wanted"), make("another")]);
            let chip = MountChip::new(dir.clone(), false);
            let bind = || {
                store.awaiting_root.with(|map| {
                    map.insert(
                        "wanted".into(),
                        BoundPrompts {
                            root: "/agent/7".into(),
                            project: Some("source".into()),
                            inputs: vec![("first".into(), false, vec![chip.clone()])],
                        },
                    );
                })
            };
            let live = |key: &str, agent: &str| {
                store.apply(Update::Live {
                    key: key.into(),
                    agent: agent.into(),
                    epoch: 0,
                })
            };
            bind();
            live("another", "/agent/7");
            assert!(rx.try_recv().is_err());
            live("wanted", "/agent/7");
            assert!(
                matches!(rx.try_recv(),Ok(Intent::Submit{key,agent,mounts,body,..}) if
                key=="wanted" && agent=="/agent/7" && mounts==vec![chip.clone()] && body=="first")
            );
            live("wanted", "/agent/7");
            assert!(rx.try_recv().is_err());
            bind();
            store.selected_project.set(Some("source".into()));
            live("wanted", "/agent/10");
            assert_eq!(store.draft.get_untracked(), "first");
            assert_eq!(store.mount_chips.get_untracked(), vec![chip]);
            live("wanted", "/agent/7");
            assert!(rx.try_recv().is_err());
            assert!(store.awaiting_root.with(|map| map.is_empty()));
        });
    }

    #[test]
    fn concurrent_start_prompts_preserve_per_project_fifo_and_lock() {
        let mut prompts = HashMap::new();
        let dir_a = PathBuf::from("/tmp/proj-a");
        let dir_b = PathBuf::from("/tmp/proj-b");
        let chip = MountChip::new(PathBuf::from("/tmp/notes"), false);
        enqueue_start_prompt(
            &mut prompts,
            &dir_a,
            "first-a".into(),
            false,
            vec![chip.clone()],
        );
        enqueue_start_prompt(&mut prompts, &dir_b, "first-b".into(), true, Vec::new());
        enqueue_start_prompt(&mut prompts, &dir_a, "second-a".into(), true, Vec::new());

        assert_eq!(
            take_start_prompts(&mut prompts, &dir_a),
            vec![
                ("first-a".into(), false, vec![chip]),
                ("second-a".into(), true, Vec::new()),
            ]
        );
        assert!(take_start_prompts(&mut prompts, &dir_a).is_empty());
        assert_eq!(
            take_start_prompts(&mut prompts, &dir_b),
            vec![("first-b".into(), true, Vec::new())]
        );

        let mut waking = HashSet::new();
        assert!(mark_waking(&mut waking, &dir_a));
        assert!(!mark_waking(&mut waking, &dir_a));
        assert!(mark_waking(&mut waking, &dir_b));
        clear_waking(&mut waking, &dir_a);
        assert!(mark_waking(&mut waking, &dir_a));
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

    #[test]
    fn sidebar_selection_expands_new_projects_and_toggles_the_current_one() {
        assert_eq!(
            sidebar_selection_transition(Some("proj-a"), "proj-b", false),
            (true, true)
        );
        assert_eq!(
            sidebar_selection_transition(None, "proj-a", false),
            (true, true)
        );
        assert_eq!(
            sidebar_selection_transition(Some("proj-a"), "proj-a", true),
            (false, false)
        );
        assert_eq!(
            sidebar_selection_transition(Some("proj-a"), "proj-a", false),
            (false, true)
        );
    }

    #[test]
    fn theme_mode_resolves_system_and_round_trips_wire_values() {
        assert!(ThemeMode::System.resolve(true));
        assert!(!ThemeMode::System.resolve(false));
        assert!(ThemeMode::Dark.resolve(false));
        assert!(!ThemeMode::Light.resolve(true));
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            assert_eq!(ThemeMode::from_wire(mode.to_wire()), Some(mode));
        }
        assert_eq!(parse_theme_mode("black"), ThemeMode::Dark);
        assert_eq!(parse_theme_mode("field-silver"), ThemeMode::System);
        assert_eq!(ThemeMode::System.next(), ThemeMode::Light);
        assert_eq!(ThemeMode::Dark.next(), ThemeMode::System);
    }

    #[test]
    fn ephemeral_project_launch_preserves_directory_and_queued_prompts() {
        let project_dir = PathBuf::from("/tmp/ephemeral-proj");
        let (name, dir) = managed_instance_metadata("ephemeral-proj", &project_dir, false);
        assert_eq!(name, "ephemeral-proj");
        assert_eq!(dir.as_deref(), Some(project_dir.as_path()));

        let mut proj_ephemeral = instance("eeeeeeee-1", Link::Live, 0);
        proj_ephemeral.managed = true;
        proj_ephemeral.ephemeral = true;
        proj_ephemeral.project_name = Some(name);
        proj_ephemeral.project_dir = dir;
        assert!(!proj_ephemeral.is_scratchpad());

        let mut prompts = HashMap::new();
        enqueue_start_prompt(
            &mut prompts,
            &project_dir,
            "first prompt".into(),
            false,
            Vec::new(),
        );
        let drained_dir = proj_ephemeral
            .project_dir
            .as_deref()
            .expect("ephemeral project launch retains launch directory");
        assert_eq!(
            take_start_prompts(&mut prompts, drained_dir),
            vec![("first prompt".into(), false, Vec::new())]
        );

        let (scratch_name, scratch_dir) =
            managed_instance_metadata("scratch", Path::new("/tmp/alan-scratch-1"), true);
        assert_eq!(scratch_name, "Quick Chat");
        assert_eq!(scratch_dir, None);

        let mut scratchpad = instance("ffffffff-1", Link::Live, 0);
        scratchpad.managed = true;
        scratchpad.ephemeral = true;
        scratchpad.project_name = Some(scratch_name);
        scratchpad.project_dir = scratch_dir;
        assert!(scratchpad.is_scratchpad());
    }

    #[test]
    fn empty_command_prefix_submission_is_rejected_by_draft_gate() {
        assert_eq!(evaluate_draft_submit("   "), DraftSubmitGate::IgnoreEmpty);
        for invalid in ["!", "!   ", "   !  "] {
            assert_eq!(
                evaluate_draft_submit(invalid),
                DraftSubmitGate::Reject("Enter a command after !".into())
            );
        }
        assert_eq!(evaluate_draft_submit("!pwd"), DraftSubmitGate::Proceed);
        assert_eq!(evaluate_draft_submit(":force"), DraftSubmitGate::Proceed);
    }

    #[test]
    fn rebinding_known_project_preserves_streams_and_counts() {
        use crate::cli_bridge::{ProjectCountsDto, WorkstreamDto};

        let existing = ProjectRecordDto {
            project_key: "proj-1".into(),
            canonical_root_path: PathBuf::from("/tmp/proj-1"),
            grant_ref: Some("grant-a".into()),
            counts: ProjectCountsDto {
                running: 0,
                idle: 1,
                paused_error: 0,
                archived: 0,
            },
            active_non_archived: 1,
            unread_inbox_count: 3,
            streams: vec![WorkstreamDto {
                name: "feat-x".into(),
                scope: "Build feature X".into(),
                persistence: "persistent".into(),
                state: "idle".into(),
                write_mode: "worktree".into(),
                worktree_ref: None,
                cron_binding: None,
                updated_at: String::new(),
            }],
        };
        let mut list = vec![existing];
        let rebound = ProjectRecordDto {
            project_key: "proj-1".into(),
            canonical_root_path: PathBuf::from("/tmp/proj-1"),
            grant_ref: None,
            counts: ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: Vec::new(),
        };

        upsert_bound_project_in(&mut list, rebound);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].streams.len(), 1);
        assert_eq!(list[0].unread_inbox_count, 3);
        assert_eq!(list[0].active_non_archived, 1);
        assert_eq!(list[0].grant_ref.as_deref(), Some("grant-a"));
    }
}
