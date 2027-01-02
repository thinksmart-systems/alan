//! Pure, deterministic scope classification, filtering, and machine picker projection.

use super::{HostScope, MachineScope, PeerConnectionState, ScopeDotTone};
use crate::desktop::Target;
use crate::desktop::layout::Environment;
use crate::platform_chrome::PlatformChrome;
use crate::workstation::WorkstationPlacement;

/// Plain snapshot of one attached Alan instance for pure classification and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstanceFact {
    pub boot_id: String,
    pub is_live: bool,
}

/// Plain snapshot of Local Persistent VM Workstation state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VmFact {
    pub name: String,
    pub placement: WorkstationPlacement,
    pub running: bool,
    pub fail_closed_blocked: bool,
    pub substrate_unavailable: bool,
    pub busy_label: Option<&'static str>,
    pub boot_id: Option<String>,
    pub known_boot_ids: Vec<String>,
    pub has_endpoint: bool,
    pub detail: Option<String>,
}

impl Default for VmFact {
    fn default() -> Self {
        Self {
            name: crate::workstation::DEFAULT_WORKSTATION_NAME.to_string(),
            placement: WorkstationPlacement::LocalHostNative,
            running: false,
            fail_closed_blocked: false,
            substrate_unavailable: false,
            busy_label: None,
            boot_id: None,
            known_boot_ids: Vec::new(),
            has_endpoint: false,
            detail: None,
        }
    }
}

impl VmFact {
    pub(crate) fn owns_boot(&self, boot_id: &str) -> bool {
        !boot_id.is_empty()
            && (self.boot_id.as_deref() == Some(boot_id)
                || self.known_boot_ids.iter().any(|b| b == boot_id))
    }

    pub(crate) fn status_label(&self) -> &'static str {
        if let Some(busy) = self.busy_label {
            busy
        } else if self.fail_closed_blocked || self.substrate_unavailable {
            "Unavailable"
        } else if self.running {
            "Running"
        } else {
            "Stopped"
        }
    }

    pub(crate) fn dot_tone(&self) -> ScopeDotTone {
        if self.busy_label.is_some() {
            ScopeDotTone::Wait
        } else if self.fail_closed_blocked || self.substrate_unavailable {
            ScopeDotTone::Danger
        } else if self.running {
            ScopeDotTone::Run
        } else {
            ScopeDotTone::Muted
        }
    }
}

/// Plain snapshot of one Alan Anywhere paired peer or active remote attachment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerFact {
    pub peer_id: String,
    pub label: String,
    pub state: PeerConnectionState,
    pub boot_id: Option<String>,
    pub lease_id: Option<String>,
    pub offline_reason: Option<String>,
    pub inbound_connected: bool,
}

impl PeerFact {
    pub(crate) fn host_scope(&self) -> HostScope {
        HostScope::RemotePeer {
            peer_id: self.peer_id.clone(),
            label: self.label.clone(),
        }
    }
}

/// Self-contained snapshot of Store state consumed by pure scope projections and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeSnapshot {
    pub local_device_label: String,
    pub instances: Vec<InstanceFact>,
    pub open_targets: Vec<Target>,
    pub vm: VmFact,
    pub peers: Vec<PeerFact>,
}

impl Default for ScopeSnapshot {
    fn default() -> Self {
        Self {
            local_device_label: PlatformChrome::current().device_label.to_string(),
            instances: Vec::new(),
            open_targets: Vec::new(),
            vm: VmFact::default(),
            peers: Vec::new(),
        }
    }
}

/// Projected display text and status indicator for the top-left switcher capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CapsuleDisplay {
    pub label: String,
    pub tooltip: String,
    pub dot: Option<ScopeDotTone>,
}

/// Classify any `boot_id` onto its owning [`HostScope`].
pub(crate) fn classify_boot_host_pure(snap: &ScopeSnapshot, boot_id: &str) -> HostScope {
    if let Some(peer) = snap
        .peers
        .iter()
        .find(|p| p.boot_id.as_deref() == Some(boot_id))
    {
        return peer.host_scope();
    }
    if snap.vm.owns_boot(boot_id) {
        return HostScope::LocalVm;
    }
    HostScope::LocalNative
}

fn placement_host(pin: Option<WorkstationPlacement>, global: WorkstationPlacement) -> HostScope {
    if pin.unwrap_or(global) == WorkstationPlacement::LocalVm {
        HostScope::LocalVm
    } else {
        HostScope::LocalNative
    }
}

pub(super) fn target_host(snap: &ScopeSnapshot, target: &Target) -> Option<HostScope> {
    match target {
        Target::Monitor
        | Target::Settings
        | Target::Quartermaster
        | Target::Memory
        | Target::Welcome
        | Target::Home => None,
        Target::Agent(boot, _)
        | Target::Record(boot, _)
        | Target::Namespace(boot)
        | Target::Diff(boot)
        | Target::Blank(Environment::Boot(boot)) => Some(classify_boot_host_pure(snap, boot)),
        Target::Project(_) | Target::RestoringSlot(_) | Target::ExternalWindow(_) => {
            Some(HostScope::LocalNative)
        }
        Target::Blank(Environment::Home(pin) | Environment::Project(_, pin)) => {
            Some(placement_host(*pin, snap.vm.placement))
        }
    }
}

pub(crate) fn tile_matches_scope_pure(
    snap: &ScopeSnapshot,
    target: &Target,
    scope: &MachineScope,
) -> bool {
    match scope {
        MachineScope::All => true,
        MachineScope::Host(host) => {
            target_host(snap, target).is_none_or(|owner| owner.same_host(host))
        }
    }
}

/// Pure label, tooltip, and status-dot projection for the top-left switcher capsule.
pub(crate) fn capsule_display(
    snap: &ScopeSnapshot,
    scope: &MachineScope,
    window_width: f32,
) -> CapsuleDisplay {
    match scope {
        MachineScope::All => {
            let label = if window_width > 980.0 {
                "All Machines".to_string()
            } else {
                "All".to_string()
            };
            let (dot, tooltip) = if snap.vm.fail_closed_blocked {
                (
                    Some(ScopeDotTone::Danger),
                    "All Machines · Local VM substrate unavailable".to_string(),
                )
            } else {
                (None, "Show windows from all machines".to_string())
            };
            CapsuleDisplay {
                label,
                tooltip,
                dot,
            }
        }
        MachineScope::Host(host) => match host {
            HostScope::LocalNative => {
                let label = host.short_label(&snap.local_device_label);
                CapsuleDisplay {
                    tooltip: format!("Machine · {label}"),
                    label,
                    dot: None,
                }
            }
            HostScope::LocalVm => {
                let status = snap.vm.status_label();
                CapsuleDisplay {
                    label: "Local VM".to_string(),
                    tooltip: format!("Machine · Local VM ({}) · {status}", snap.vm.name),
                    dot: Some(snap.vm.dot_tone()),
                }
            }
            HostScope::RemotePeer { peer_id, label } => {
                let peer = snap.peers.iter().find(|p| p.peer_id == *peer_id);
                let live_label = peer.map_or_else(|| label.clone(), |p| p.label.clone());
                let (dot, status) = match peer {
                    Some(p) => (
                        p.state.dot_tone(p.inbound_connected),
                        p.state.status_label(p.inbound_connected),
                    ),
                    None => (ScopeDotTone::Muted, "Offline"),
                };
                CapsuleDisplay {
                    tooltip: format!("Machine · {live_label} · {status}"),
                    label: live_label,
                    dot: Some(dot),
                }
            }
        },
    }
}

/// Human-readable name for a scope used in empty-scope banners and actions.
pub(crate) fn scope_display_label(snap: &ScopeSnapshot, scope: &MachineScope) -> String {
    capsule_display(snap, scope, 1280.0).label
}

/// Resolve the target [`Environment`] for `⌘N` within a given scope (pure variant).
///
/// Fails closed with an actionable message when a Local VM or Remote Peer scope
/// has no live boot to target, rather than silently falling back to Host-Native `Home`.
pub(crate) fn new_environment_for_scope_pure(
    snap: &ScopeSnapshot,
    scope: &MachineScope,
    fallback_focus_env: Environment,
) -> Result<Environment, String> {
    let vm_unavailable = || {
        let name = if snap.vm.name.trim().is_empty() {
            "default"
        } else {
            snap.vm.name.as_str()
        };
        format!(
            "Local VM Workstation `{name}` is not running. Boot or attach Local VM before starting a new VM chat."
        )
    };
    let remote_unavailable = |peer_id: &str, fallback_label: &str| {
        let peer = snap.peers.iter().find(|p| p.peer_id == peer_id);
        let label = peer.map(|p| p.label.as_str()).unwrap_or(fallback_label);
        if peer.is_some_and(|p| {
            matches!(
                p.state,
                PeerConnectionState::Attached
                    | PeerConnectionState::Direct
                    | PeerConnectionState::Relay
            )
        }) {
            format!(
                "New standalone chats are not supported on {label}. Open the attached session on {label} instead."
            )
        } else {
            format!(
                "{label} is not attached. Attach {label} before opening a session on this device."
            )
        }
    };
    let host = match scope {
        MachineScope::All => match &fallback_focus_env {
            Environment::Boot(boot) => classify_boot_host_pure(snap, boot),
            _ => return Ok(fallback_focus_env),
        },
        MachineScope::Host(host) => host.clone(),
    };
    let placement = match &host {
        HostScope::RemotePeer { peer_id, label } => return Err(remote_unavailable(peer_id, label)),
        HostScope::LocalVm
            if !snap.vm.running
                || snap.vm.fail_closed_blocked
                || snap.vm.substrate_unavailable
                || !snap.vm.has_endpoint
                || snap.vm.boot_id.is_none() =>
        {
            return Err(vm_unavailable());
        }
        HostScope::LocalVm => WorkstationPlacement::LocalVm,
        HostScope::LocalNative => WorkstationPlacement::LocalHostNative,
    };
    Ok(match fallback_focus_env {
        Environment::Project(key, pin) if placement_host(pin, snap.vm.placement) == host => {
            Environment::Project(key, Some(placement))
        }
        Environment::Boot(boot)
            if host == HostScope::LocalNative && classify_boot_host_pure(snap, &boot) == host =>
        {
            Environment::Boot(boot)
        }
        _ => Environment::Home(Some(placement)),
    })
}

pub(crate) fn preferred_boot_for_scope_pure(
    snap: &ScopeSnapshot,
    scope: &MachineScope,
) -> Option<String> {
    let MachineScope::Host(host) = scope else {
        return None;
    };
    snap.instances
        .iter()
        .find(|i| i.is_live && classify_boot_host_pure(snap, &i.boot_id).same_host(host))
        .map(|i| i.boot_id.clone())
}

pub(crate) fn count_open_tiles_for_scope(snap: &ScopeSnapshot, scope: &MachineScope) -> usize {
    snap.open_targets
        .iter()
        .filter(|t| match scope {
            MachineScope::All => true,
            MachineScope::Host(host) => {
                target_host(snap, t).is_some_and(|owner| owner.same_host(host))
            }
        })
        .count()
}
