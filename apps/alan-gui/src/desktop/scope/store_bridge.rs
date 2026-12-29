//! Reactive [`Store`] bridges connecting pure scope projections to live GUI signals.

use nsh_core::prelude::untracked;

use super::projection::{
    InstanceFact, PeerFact, ProjectFact, ScopeSnapshot, ScopedAgentFact, VmFact,
    new_environment_for_scope_pure, preferred_boot_for_scope_pure, tile_matches_scope_pure,
};
use super::{HostScope, NamespaceScope, PeerConnectionState};
use crate::desktop::layout::Environment;
use crate::desktop::{Target, current, instance};
use crate::platform_chrome::PlatformChrome;
use crate::remote::{RemoteAttachPhase, RemoteAttachmentEntry, short_node_id};
use crate::state::{Link, Store, same_dir};
use crate::workstation::{WorkstationLifecycleState, WorkstationOperation};

fn non_empty_peer_label(device_label: &str, peer_id: &str) -> String {
    let trimmed = device_label.trim();
    if trimmed.is_empty() {
        short_node_id(peer_id)
    } else {
        trimmed.to_string()
    }
}

fn peer_fact_from_attachment(
    peer_id: &str,
    label: String,
    inbound_connected: bool,
    att: Option<&RemoteAttachmentEntry>,
) -> PeerFact {
    match att.map(|a| &a.phase) {
        None => PeerFact {
            peer_id: peer_id.to_string(),
            label,
            state: PeerConnectionState::Detached,
            boot_id: None,
            lease_id: None,
            offline_reason: None,
            inbound_connected,
        },
        Some(RemoteAttachPhase::Connecting) => PeerFact {
            peer_id: peer_id.to_string(),
            label,
            state: PeerConnectionState::Connecting,
            boot_id: None,
            lease_id: None,
            offline_reason: None,
            inbound_connected,
        },
        Some(RemoteAttachPhase::Attached {
            boot_id,
            lease_id,
            transport_path,
            ..
        }) => {
            let state = if transport_path.trim().to_ascii_lowercase().contains("relay") {
                PeerConnectionState::Relay
            } else {
                PeerConnectionState::Direct
            };
            PeerFact {
                peer_id: peer_id.to_string(),
                label,
                state,
                boot_id: Some(boot_id.clone()),
                lease_id: Some(lease_id.clone()),
                offline_reason: None,
                inbound_connected,
            }
        }
        Some(RemoteAttachPhase::Reconnecting { boot_id, lease_id }) => PeerFact {
            peer_id: peer_id.to_string(),
            label,
            state: PeerConnectionState::Reconnecting,
            boot_id: boot_id.clone(),
            lease_id: Some(lease_id.clone()),
            offline_reason: None,
            inbound_connected,
        },
        Some(RemoteAttachPhase::Offline {
            boot_id,
            lease_id,
            reason,
        }) => PeerFact {
            peer_id: peer_id.to_string(),
            label,
            state: PeerConnectionState::Offline,
            boot_id: boot_id.clone(),
            lease_id: lease_id.clone(),
            offline_reason: Some(reason.clone()),
            inbound_connected,
        },
    }
}

/// Snapshot the reactive [`Store`] into a plain [`ScopeSnapshot`].
pub(crate) fn snapshot_from_store(store: Store) -> ScopeSnapshot {
    let open_targets: Vec<Target> = store
        .desktop
        .board
        .with(|b| b.visible().map(|t| t.target.clone()).collect());
    snapshot_facts(store, open_targets)
}

fn snapshot_facts(store: Store, open_targets: Vec<Target>) -> ScopeSnapshot {
    let projects: Vec<(String, std::path::PathBuf, String)> = store.projects.with(|list| {
        list.iter()
            .map(|p| {
                (
                    p.project_key.clone(),
                    p.canonical_root_path.clone(),
                    p.display_name(),
                )
            })
            .collect()
    });
    let project_key_for_dir = |dir: &std::path::Path| -> Option<String> {
        projects
            .iter()
            .find(|(_, root, _)| same_dir(root, dir))
            .map(|(k, _, _)| k.clone())
    };

    let mut scoped_agents: Vec<ScopedAgentFact> = store.scoped_workstreams.with(|list| {
        list.iter()
            .map(|s| ScopedAgentFact {
                boot_id: s.boot.clone(),
                agent_path: s.agent.clone(),
                project_key: projects
                    .iter()
                    .find(|(k, dir, _)| s.belongs_to(k, dir))
                    .map(|(key, _, _)| key.clone()),
                ephemeral: false,
            })
            .collect()
    });
    store.ephemeral_scoped_agents.with(|list| {
        for (boot_id, agent_path) in list {
            if let Some(existing) = scoped_agents
                .iter_mut()
                .find(|s| s.boot_id == *boot_id && s.agent_path == *agent_path)
            {
                existing.ephemeral = true;
            } else {
                scoped_agents.push(ScopedAgentFact {
                    boot_id: boot_id.clone(),
                    agent_path: agent_path.clone(),
                    project_key: None,
                    ephemeral: true,
                });
            }
        }
    });

    let instances: Vec<InstanceFact> = store.instances.with(|list| {
        list.iter()
            .map(|inst| {
                let agent_path = inst.agent_path();
                // Keep boot-level project ownership separate from child workstream
                // entries in `scoped_agents` so focusing a project child inside the
                // canonical host never reclassifies the Personal root or sibling agents.
                let project_key = inst.project_dir.as_deref().and_then(project_key_for_dir);
                let is_ephemeral_focused = scoped_agents
                    .iter()
                    .any(|s| s.boot_id == inst.key() && s.agent_path == agent_path && s.ephemeral);
                InstanceFact {
                    boot_id: inst.key().to_string(),
                    short_id: inst.candidate.short_id(),
                    label: inst.label(),
                    project_name: inst.project_name.clone(),
                    project_key,
                    agent_path,
                    is_live: inst.link == Link::Live,
                    is_managed: inst.managed,
                    is_canonical: inst.candidate.is_canonical(),
                    is_scratchpad: inst.is_scratchpad(),
                    is_ephemeral_focused,
                }
            })
            .collect()
    });

    let vm = store.workstation.with(|w| {
        let busy_label = w.in_flight.map(|f| match f.op {
            WorkstationOperation::RefreshStatus => "Checking…",
            WorkstationOperation::Boot => "Booting…",
            WorkstationOperation::Stop => "Stopping…",
            WorkstationOperation::Snapshot => "Snapshotting…",
            WorkstationOperation::Rollback => "Rolling back…",
            WorkstationOperation::Reset => "Resetting…",
        });
        let detail = w.last_error.clone().or_else(|| {
            w.status
                .as_ref()
                .map(|s| s.backend_detail.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        VmFact {
            name: w.workstation_name.clone(),
            placement: w.placement,
            running: w.is_vm_running(),
            fail_closed_blocked: w.is_fail_closed_blocked(),
            substrate_unavailable: w.is_substrate_unavailable(),
            busy_label,
            boot_id: w.status.as_ref().and_then(|s| s.boot_id.clone()),
            known_boot_ids: w.known_boot_ids.clone(),
            has_endpoint: w.status.as_ref().is_some_and(|s| {
                s.state == WorkstationLifecycleState::Running && s.endpoint_dir.is_some()
            }),
            detail,
        }
    });

    let peers = store.remote.with(|r| {
        let mut out = Vec::new();
        for peer in &r.peers {
            let label = non_empty_peer_label(&peer.device_label, &peer.peer_id);
            let inbound = r.is_peer_connected(&peer.peer_id);
            let att = r.attachment_for_peer(&peer.peer_id);
            out.push(peer_fact_from_attachment(
                &peer.peer_id,
                label,
                inbound,
                att,
            ));
        }
        for att in &r.attachments {
            if out.iter().any(|p| p.peer_id == att.peer_id) {
                continue;
            }
            let label = non_empty_peer_label(&att.device_label, &att.peer_id);
            let inbound = r.is_peer_connected(&att.peer_id);
            out.push(peer_fact_from_attachment(
                &att.peer_id,
                label,
                inbound,
                Some(att),
            ));
        }
        out
    });

    ScopeSnapshot {
        local_device_label: PlatformChrome::current().device_label.to_string(),
        instances,
        projects: projects
            .into_iter()
            .map(|(project_key, _, display_name)| ProjectFact {
                project_key,
                display_name,
            })
            .collect(),
        scoped_agents,
        open_targets,
        vm,
        peers,
    }
}

/// Pre-snapshotted non-destructive scope predicate safe to evaluate inside `Board` borrows.
pub(crate) struct ScopeMatcher {
    scope: NamespaceScope,
    snap: Option<ScopeSnapshot>,
}

impl ScopeMatcher {
    /// Build a reactive scope matcher tracking `desktop.scope` and backing host/project signals.
    pub(crate) fn for_store(store: Store) -> Self {
        let scope = store.desktop.scope.get();
        let snap =
            (!matches!(scope, NamespaceScope::All)).then(|| snapshot_facts(store, Vec::new()));
        Self { scope, snap }
    }

    /// Build a one-shot untracked scope matcher for mutations and command handlers.
    pub(crate) fn for_store_untracked(store: Store) -> Self {
        untracked(|| Self::for_store(store))
    }

    pub(crate) fn is_filtered(&self) -> bool {
        !matches!(self.scope, NamespaceScope::All)
    }

    pub(crate) fn matches(&self, target: &Target) -> bool {
        match &self.snap {
            None => true,
            Some(snap) => tile_matches_scope_pure(snap, target, &self.scope),
        }
    }
}

/// Non-destructive scope filter over a desktop [`Target`] backed by live [`Store`] signals.
pub(crate) fn tile_matches_scope(store: Store, target: &Target, scope: &NamespaceScope) -> bool {
    if matches!(scope, NamespaceScope::All)
        || matches!(
            target,
            Target::Monitor
                | Target::Settings
                | Target::Quartermaster
                | Target::Memory
                | Target::Welcome
                | Target::Home
        )
    {
        return true;
    }
    let snap = snapshot_facts(store, Vec::new());
    tile_matches_scope_pure(&snap, target, scope)
}

/// Lightweight host badge for a tile title bar; `None` on local Host-Native tiles.
pub(crate) fn host_badge_for_target(store: Store, target: &Target) -> Option<String> {
    match target {
        Target::Blank(Environment::Home(pin) | Environment::Project(_, pin)) => {
            let effective = pin.unwrap_or_else(|| store.workstation.with(|w| w.placement));
            (effective == crate::workstation::WorkstationPlacement::LocalVm)
                .then(|| "Local VM".to_string())
        }
        Target::Agent(b, _)
        | Target::Namespace(b)
        | Target::Diff(b)
        | Target::Blank(Environment::Boot(b)) => {
            crate::desktop::island::host_label_for_instance(store, b)
        }
        Target::Monitor
        | Target::Settings
        | Target::Quartermaster
        | Target::Memory
        | Target::Welcome
        | Target::Home
        | Target::Project(_)
        | Target::RestoringSlot(_) => None,
    }
}

fn focus_fallback_environment(store: Store) -> Environment {
    let source = store
        .desktop
        .board
        .with_untracked(|b| b.active.and_then(|id| b.tile(id)).map(|t| t.target.clone()))
        .unwrap_or_else(|| untracked(|| current(store)));
    let is_vm_boot = |boot_id: &str| store.workstation.with_untracked(|w| w.owns_boot(boot_id));
    let boot_pin = |boot_id: &str| {
        Some(if is_vm_boot(boot_id) {
            crate::workstation::WorkstationPlacement::LocalVm
        } else {
            crate::workstation::WorkstationPlacement::LocalHostNative
        })
    };
    let boot_env = |boot_id: String| {
        if store
            .remote
            .with_untracked(|r| r.attachment_for_boot(&boot_id).is_some())
        {
            Environment::Home(None)
        } else if is_vm_boot(&boot_id) {
            Environment::Home(Some(crate::workstation::WorkstationPlacement::LocalVm))
        } else {
            Environment::Boot(boot_id)
        }
    };
    match source {
        Target::Agent(k, agent) => {
            if let Some(project_key) = store.project_key_for_scoped_agent(&k, &agent) {
                Environment::Project(project_key, boot_pin(&k))
            } else if untracked(|| instance(store, &k)).is_some_and(|i| i.is_scratchpad())
                || store.is_ephemeral_scoped_agent(&k, &agent)
            {
                Environment::Home(boot_pin(&k))
            } else {
                boot_env(k)
            }
        }
        Target::Namespace(k) | Target::Diff(k) => {
            let inst = untracked(|| instance(store, &k));
            let scoped_key = inst
                .as_ref()
                .and_then(|i| store.project_key_for_scoped_agent(&k, &i.agent_path()));
            if let Some(project_key) = scoped_key {
                Environment::Project(project_key, boot_pin(&k))
            } else if inst.is_some_and(|i| {
                i.is_scratchpad() || store.is_ephemeral_scoped_agent(&k, &i.agent_path())
            }) {
                Environment::Home(boot_pin(&k))
            } else {
                boot_env(k)
            }
        }
        Target::Project(k) => Environment::Project(k, None),
        Target::Blank(e) => e,
        Target::Home
        | Target::Monitor
        | Target::Settings
        | Target::Quartermaster
        | Target::Memory
        | Target::Welcome
        | Target::RestoringSlot(_) => Environment::Home(None),
    }
}

/// Resolve the [`Environment`] for `⌘N` so new views land inside the active scope.
pub(crate) fn new_environment_for_scope(
    store: Store,
    scope: &NamespaceScope,
) -> Result<Environment, String> {
    let fallback = focus_fallback_environment(store);
    if matches!(scope, NamespaceScope::All) {
        return Ok(fallback);
    }
    let snap = untracked(|| snapshot_facts(store, Vec::new()));
    new_environment_for_scope_pure(&snap, scope, fallback)
}

/// Store-backed lookup for the preferred live `boot_id` inside `scope`.
pub(crate) fn preferred_boot_for_scope(store: Store, scope: &NamespaceScope) -> Option<String> {
    if matches!(scope, NamespaceScope::All) {
        return None;
    }
    let snap = untracked(|| snapshot_facts(store, Vec::new()));
    preferred_boot_for_scope_pure(&snap, scope)
}

/// Read-only `(scope_kind, scope_label)` telemetry for `nsh-agent/0.3` disclosure state.
pub(crate) fn active_scope_telemetry(store: Store) -> (&'static str, String) {
    let current = store.desktop.scope.get();
    let kind = match &current {
        NamespaceScope::All => "all",
        NamespaceScope::Host(_) => "host",
        NamespaceScope::Domain { .. } => "domain",
    };
    let snap = snapshot_facts(store, Vec::new());
    let label = super::projection::scope_display_label(&snap, &current);
    (kind, label)
}

/// Find the newest live scoped workstream `(boot_id, agent_path)` for `project_key`
/// restricted to `host`.
pub(crate) fn find_live_scoped_agent_for_project(
    store: Store,
    host: &HostScope,
    project_key: &str,
) -> Option<(String, String)> {
    let dir = store.projects.with_untracked(|list| {
        list.iter()
            .find(|p| p.project_key == project_key)
            .map(|p| p.canonical_root_path.clone())
    })?;
    let snap = untracked(|| snapshot_facts(store, Vec::new()));
    store.scoped_workstreams.with(|list| {
        list.iter().rev().find_map(|s| {
            if !s.belongs_to(project_key, &dir)
                || !super::projection::classify_boot_host_pure(&snap, &s.boot).same_host(host)
            {
                return None;
            }
            let live_path = untracked(|| store.live_agent(&s.boot, &s.agent))?;
            Some((s.boot.clone(), live_path))
        })
    })
}

impl Store {
    pub(in crate::desktop) fn scoped_width(&self, id: u64) -> f32 {
        self.desktop
            .board
            .with(|b| b.tile(id).map_or(0., |t| b.width(t)))
    }
    pub(in crate::desktop) fn scoped_extent(&self, tracked: bool) -> f32 {
        if tracked {
            let m = ScopeMatcher::for_store(*self);
            self.desktop
                .board
                .with(|b| b.extent_where(|t| m.matches(&t.target)))
        } else {
            let m = ScopeMatcher::for_store_untracked(*self);
            self.desktop
                .board
                .with_untracked(|b| b.extent_where(|t| m.matches(&t.target)))
        }
    }
    pub(in crate::desktop) fn scoped_has_multiple(&self) -> bool {
        let m = ScopeMatcher::for_store(*self);
        self.desktop
            .board
            .with(|b| b.visible_where(|t| m.matches(&t.target)).nth(1).is_some())
    }
    pub(in crate::desktop) fn scoped_dock_rect(&self, id: u64, track: f32) -> (f32, f32) {
        let m = ScopeMatcher::for_store(*self);
        self.desktop.board.with(|b| {
            let ext = b.extent_where(|t| m.matches(&t.target));
            let left = track * b.start_where(id, |t| m.matches(&t.target)) / ext;
            let width = b.tile(id).map_or(0., |t| track * b.width(t) / ext);
            (left, width)
        })
    }
}
