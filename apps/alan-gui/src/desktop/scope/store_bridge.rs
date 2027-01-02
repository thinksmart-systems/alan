//! Reactive [`Store`] bridges connecting pure scope projections to live GUI signals.

use nsh_core::prelude::untracked;

use super::projection::{
    InstanceFact, PeerFact, ScopeSnapshot, VmFact, new_environment_for_scope_pure,
    preferred_boot_for_scope_pure, tile_matches_scope_pure,
};
use super::{HostScope, MachineScope, PeerConnectionState};
use crate::desktop::layout::Environment;
use crate::desktop::{Target, current, instance};
use crate::platform_chrome::PlatformChrome;
use crate::remote::{RemoteAttachPhase, RemoteAttachmentEntry, short_node_id};
use crate::state::{Link, Store};
use crate::workstation::{WorkstationLifecycleState, WorkstationOperation, WorkstationPlacement};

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
            let state = match transport_path.trim().to_ascii_lowercase().as_str() {
                "direct" | "iroh-direct" => PeerConnectionState::Direct,
                "relay" | "iroh-relay" => PeerConnectionState::Relay,
                _ => PeerConnectionState::Attached,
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
    let instances = store.instances.with(|list| {
        list.iter()
            .map(|inst| InstanceFact {
                boot_id: inst.key().to_string(),
                is_live: inst.link == Link::Live,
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
        open_targets,
        vm,
        peers,
    }
}

/// Pre-snapshotted non-destructive scope predicate safe to evaluate inside `Board` borrows.
pub(crate) struct ScopeMatcher {
    scope: MachineScope,
    snap: Option<ScopeSnapshot>,
}

impl ScopeMatcher {
    /// Build a reactive scope matcher tracking `desktop.scope` and backing machine signals.
    pub(crate) fn for_store(store: Store) -> Self {
        let scope = store.desktop.scope.get();
        let snap = (!matches!(scope, MachineScope::All)).then(|| snapshot_facts(store, Vec::new()));
        Self { scope, snap }
    }

    /// Build a one-shot untracked scope matcher for mutations and command handlers.
    pub(crate) fn for_store_untracked(store: Store) -> Self {
        untracked(|| Self::for_store(store))
    }

    pub(crate) fn is_filtered(&self) -> bool {
        !matches!(self.scope, MachineScope::All)
    }

    pub(crate) fn matches_boot(&self, boot: &str) -> bool {
        match (&self.scope, &self.snap) {
            (MachineScope::Host(host), Some(snap)) => {
                super::projection::classify_boot_host_pure(snap, boot).same_host(host)
            }
            _ => true,
        }
    }

    pub(crate) fn matches(&self, target: &Target) -> bool {
        match &self.snap {
            None => true,
            Some(snap) => tile_matches_scope_pure(snap, target, &self.scope),
        }
    }
}

/// Non-destructive scope filter over a desktop [`Target`] backed by live [`Store`] signals.
pub(crate) fn tile_matches_scope(store: Store, target: &Target, scope: &MachineScope) -> bool {
    if matches!(scope, MachineScope::All)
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
            (effective == WorkstationPlacement::LocalVm).then(|| "Local VM".to_string())
        }
        Target::Agent(b, _)
        | Target::Record(b, _)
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
        | Target::ExternalWindow(_)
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
            WorkstationPlacement::LocalVm
        } else {
            WorkstationPlacement::LocalHostNative
        })
    };
    let environment = |boot: String, agent: Option<String>| {
        if store
            .remote
            .with_untracked(|r| r.attachment_for_boot(&boot).is_some())
        {
            return Environment::Boot(boot);
        }
        let pin = boot_pin(&boot);
        let instance = untracked(|| instance(store, &boot));
        let path = agent.or_else(|| instance.as_ref().map(|i| i.agent_path()));
        if let Some(path) = path {
            if let Some(project) = store.project_key_for_scoped_agent(&boot, &path) {
                return Environment::Project(project, pin);
            }
            if store.is_ephemeral_scoped_agent(&boot, &path) {
                return Environment::Home(pin);
            }
        }
        if is_vm_boot(&boot) || instance.is_some_and(|i| i.project_dir.is_none()) {
            Environment::Home(pin)
        } else {
            Environment::Boot(boot)
        }
    };
    match source {
        Target::Agent(k, agent) | Target::Record(k, agent) => environment(k, Some(agent)),
        Target::Namespace(k) | Target::Diff(k) => environment(k, None),
        Target::Project(k) => Environment::Project(k, None),
        Target::Blank(e) => e,
        Target::Home
        | Target::Monitor
        | Target::Settings
        | Target::Quartermaster
        | Target::Memory
        | Target::Welcome
        | Target::ExternalWindow(_)
        | Target::RestoringSlot(_) => Environment::Home(None),
    }
}

/// Resolve the [`Environment`] for `⌘N` so new views land inside the active scope.
pub(crate) fn new_environment_for_scope(
    store: Store,
    scope: &MachineScope,
) -> Result<Environment, String> {
    let fallback = focus_fallback_environment(store);
    let snap = untracked(|| snapshot_facts(store, Vec::new()));
    new_environment_for_scope_pure(&snap, scope, fallback)
}

/// Store-backed lookup for the preferred live `boot_id` inside `scope`.
pub(crate) fn preferred_boot_for_scope(store: Store, scope: &MachineScope) -> Option<String> {
    if matches!(scope, MachineScope::All) {
        return None;
    }
    let snap = untracked(|| snapshot_facts(store, Vec::new()));
    preferred_boot_for_scope_pure(&snap, scope)
}

/// Read-only `(scope_kind, scope_label)` telemetry for `nsh-agent/0.3` disclosure state.
pub(crate) fn active_scope_telemetry(store: Store) -> (&'static str, String) {
    let current = store.desktop.scope.get();
    let kind = match &current {
        MachineScope::All => "all",
        MachineScope::Host(_) => "host",
    };
    let snap = snapshot_facts(store, Vec::new());
    let label = super::projection::scope_display_label(&snap, &current);
    (kind, label)
}

impl Store {
    pub(in crate::desktop) fn scope_placement(&self) -> Option<WorkstationPlacement> {
        match self.desktop.scope.get_untracked() {
            MachineScope::Host(h) => match h {
                HostScope::LocalNative => Some(WorkstationPlacement::LocalHostNative),
                HostScope::LocalVm => Some(WorkstationPlacement::LocalVm),
                HostScope::RemotePeer { .. } => None,
            },
            MachineScope::All => None,
        }
    }

    pub(crate) fn draft_placement(&self, env: &Environment) -> Option<WorkstationPlacement> {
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
