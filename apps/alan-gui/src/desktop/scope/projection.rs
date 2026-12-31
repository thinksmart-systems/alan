//! Pure, deterministic scope classification, filtering, and popover tree projection.

use super::{DomainKey, HostScope, MachineScope, PeerConnectionState, ScopeDotTone};
use crate::desktop::Target;
use crate::desktop::layout::Environment;
use crate::platform_chrome::PlatformChrome;
use crate::workstation::WorkstationPlacement;

/// Plain snapshot of one attached Alan instance for pure classification and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstanceFact {
    pub boot_id: String,
    pub short_id: String,
    pub label: String,
    pub project_name: Option<String>,
    pub project_key: Option<String>,
    pub agent_path: String,
    pub is_live: bool,
    pub is_managed: bool,
    pub is_canonical: bool,
    pub is_scratchpad: bool,
    pub is_ephemeral_focused: bool,
}

/// Plain snapshot of one known bound project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectFact {
    pub project_key: String,
    pub display_name: String,
}

/// Plain snapshot of one scoped workstream / ephemeral agent inside a shared host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopedAgentFact {
    pub boot_id: String,
    pub agent_path: String,
    pub project_key: Option<String>,
    pub ephemeral: bool,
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
    pub projects: Vec<ProjectFact>,
    pub scoped_agents: Vec<ScopedAgentFact>,
    pub open_targets: Vec<Target>,
    pub vm: VmFact,
    pub peers: Vec<PeerFact>,
}

impl Default for ScopeSnapshot {
    fn default() -> Self {
        Self {
            local_device_label: PlatformChrome::current().device_label.to_string(),
            instances: Vec::new(),
            projects: Vec::new(),
            scoped_agents: Vec::new(),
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

fn project_label_in(snap: &ScopeSnapshot, key: &str) -> String {
    snap.projects
        .iter()
        .find(|p| p.project_key == key)
        .map(|p| p.display_name.clone())
        .unwrap_or_else(|| key.to_string())
}

fn remote_or_vm_boot_label(host: &HostScope, inst: Option<&InstanceFact>, boot_id: &str) -> String {
    if let Some(inst) = inst {
        if let Some(raw_name) = inst.project_name.as_deref() {
            let cleaned = raw_name
                .strip_suffix(" (remote)")
                .unwrap_or(raw_name)
                .trim();
            let same_as_host = match host {
                HostScope::RemotePeer { label, .. } => cleaned.eq_ignore_ascii_case(label),
                HostScope::LocalVm => {
                    cleaned.eq_ignore_ascii_case("Local VM") || cleaned.eq_ignore_ascii_case("Alan")
                }
                HostScope::LocalNative => false,
            };
            if !cleaned.is_empty() && !same_as_host {
                return cleaned.to_string();
            }
            return "Root".to_string();
        }
        if !inst.short_id.is_empty() {
            return format!("alan · {}", inst.short_id);
        }
    }
    let short: String = boot_id.chars().take(6).collect();
    if short.is_empty() {
        "Root".to_string()
    } else {
        format!("alan · {short}")
    }
}

/// Classify a `(boot_id, optional_agent_path)` into `(HostScope, DomainKey)`.
pub(crate) fn classify_boot_domain_pure(
    snap: &ScopeSnapshot,
    boot_id: &str,
    agent_path: Option<&str>,
) -> (HostScope, DomainKey) {
    let host = classify_boot_host_pure(snap, boot_id);
    let inst = snap.instances.iter().find(|i| i.boot_id == boot_id);
    let effective_agent = agent_path.or_else(|| inst.map(|i| i.agent_path.as_str()));

    if let Some(agent) = effective_agent
        && let Some(scoped) = snap
            .scoped_agents
            .iter()
            .find(|s| s.boot_id == boot_id && s.agent_path == agent)
    {
        if let Some(pk) = &scoped.project_key {
            return (
                host,
                DomainKey::Project {
                    key: pk.clone(),
                    label: project_label_in(snap, pk),
                },
            );
        }
        if scoped.ephemeral {
            return (host, DomainKey::Personal);
        }
    }

    match &host {
        HostScope::LocalNative => {
            if let Some(inst) = inst {
                if inst.is_scratchpad || (agent_path.is_none() && inst.is_ephemeral_focused) {
                    return (host, DomainKey::Personal);
                }
                if inst.is_canonical {
                    return (host, DomainKey::Personal);
                }
                if let Some(pk) = &inst.project_key {
                    return (
                        host,
                        DomainKey::Project {
                            key: pk.clone(),
                            label: project_label_in(snap, pk),
                        },
                    );
                }
                if inst.is_managed && inst.project_name.as_deref() == Some("Alan") {
                    return (host, DomainKey::Personal);
                }
                return (
                    host,
                    DomainKey::Boot {
                        boot_id: boot_id.to_string(),
                        label: inst.label.clone(),
                    },
                );
            }
            let short: String = boot_id.chars().take(6).collect();
            (
                host,
                DomainKey::Boot {
                    boot_id: boot_id.to_string(),
                    label: format!("alan · {short}"),
                },
            )
        }
        HostScope::LocalVm | HostScope::RemotePeer { .. } => {
            if let Some(inst) = inst
                && let Some(pk) = &inst.project_key
            {
                let label = project_label_in(snap, pk);
                return (
                    host,
                    DomainKey::Project {
                        key: pk.clone(),
                        label,
                    },
                );
            }
            let label = remote_or_vm_boot_label(&host, inst, boot_id);
            (
                host,
                DomainKey::Boot {
                    boot_id: boot_id.to_string(),
                    label,
                },
            )
        }
    }
}

fn placement_host(pin: Option<WorkstationPlacement>, global: WorkstationPlacement) -> HostScope {
    if pin.unwrap_or(global) == WorkstationPlacement::LocalVm {
        HostScope::LocalVm
    } else {
        HostScope::LocalNative
    }
}

fn classify_target_pure(snap: &ScopeSnapshot, target: &Target) -> Option<(HostScope, DomainKey)> {
    match target {
        Target::Monitor
        | Target::Settings
        | Target::Quartermaster
        | Target::Memory
        | Target::Welcome
        | Target::Home
        | Target::RestoringSlot(_) => None,
        Target::Agent(boot, agent) | Target::Record(boot, agent) => {
            Some(classify_boot_domain_pure(snap, boot, Some(agent)))
        }
        Target::Namespace(boot) | Target::Diff(boot) => {
            Some(classify_boot_domain_pure(snap, boot, None))
        }
        Target::Project(pk) => Some((
            HostScope::LocalNative,
            DomainKey::Project {
                key: pk.clone(),
                label: project_label_in(snap, pk),
            },
        )),
        Target::Blank(Environment::Project(pk, pin)) => Some((
            placement_host(*pin, snap.vm.placement),
            DomainKey::Project {
                key: pk.clone(),
                label: project_label_in(snap, pk),
            },
        )),
        Target::Blank(Environment::Home(pin)) => {
            Some((placement_host(*pin, snap.vm.placement), DomainKey::Personal))
        }
        Target::Blank(Environment::Boot(boot)) => Some(classify_boot_domain_pure(snap, boot, None)),
    }
}

fn scope_matches_classified(scope: &MachineScope, host: &HostScope, domain: &DomainKey) -> bool {
    match scope {
        MachineScope::All => true,
        MachineScope::Host(h) => host.same_host(h),
        MachineScope::Domain {
            host: sh,
            domain: sd,
        } => host.same_host(sh) && domain.same_domain(sd),
    }
}

/// Pure, testable scope filter over any desktop [`Target`].
pub(crate) fn tile_matches_scope_pure(
    snap: &ScopeSnapshot,
    target: &Target,
    scope: &MachineScope,
) -> bool {
    if matches!(scope, MachineScope::All) {
        return true;
    }
    match target {
        Target::Monitor | Target::Settings | Target::Welcome | Target::Home => true,
        Target::RestoringSlot(_) => matches!(scope, MachineScope::Host(HostScope::LocalNative)),
        _ => classify_target_pure(snap, target)
            .is_some_and(|(host, domain)| scope_matches_classified(scope, &host, &domain)),
    }
}

fn target_owned_by_scope(snap: &ScopeSnapshot, target: &Target, scope: &MachineScope) -> bool {
    match scope {
        MachineScope::All => true,
        _ => match target {
            Target::RestoringSlot(_) => {
                matches!(scope, MachineScope::Host(HostScope::LocalNative))
            }
            _ => classify_target_pure(snap, target)
                .is_some_and(|(host, domain)| scope_matches_classified(scope, &host, &domain)),
        },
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
        MachineScope::Domain { host, domain } => {
            let label = format!(
                "{} / {}",
                host.short_label(&snap.local_device_label),
                domain.label()
            );
            CapsuleDisplay {
                tooltip: label.clone(),
                label,
                dot: None,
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
        MachineScope::Domain { host, domain } => {
            let pin = match host {
                HostScope::LocalNative => WorkstationPlacement::LocalHostNative,
                HostScope::LocalVm => WorkstationPlacement::LocalVm,
                HostScope::RemotePeer { peer_id, label } => {
                    return Err(remote_unavailable(peer_id, label));
                }
            };
            let env = match domain {
                DomainKey::Personal => Environment::Home(Some(pin)),
                DomainKey::Project { key, .. } => Environment::Project(key.clone(), Some(pin)),
                DomainKey::Boot { boot_id, .. } => Environment::Boot(boot_id.clone()),
            };
            return new_environment_for_scope_pure(snap, &MachineScope::Host(host.clone()), env);
        }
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
    match scope {
        MachineScope::All => None,
        MachineScope::Host(host) => snap
            .instances
            .iter()
            .find(|i| i.is_live && classify_boot_host_pure(snap, &i.boot_id).same_host(host))
            .map(|i| i.boot_id.clone()),
        MachineScope::Domain {
            domain: DomainKey::Boot { boot_id, .. },
            ..
        } => Some(boot_id.clone()),
        MachineScope::Domain { host, domain } => {
            if let Some(inst) = snap
                .instances
                .iter()
                .find(|i| {
                    i.is_live && {
                        let (h, d) =
                            classify_boot_domain_pure(snap, &i.boot_id, Some(&i.agent_path));
                        h.same_host(host) && d.same_domain(domain)
                    }
                })
                .or_else(|| {
                    snap.instances.iter().find(|i| {
                        let (h, d) =
                            classify_boot_domain_pure(snap, &i.boot_id, Some(&i.agent_path));
                        h.same_host(host) && d.same_domain(domain)
                    })
                })
            {
                return Some(inst.boot_id.clone());
            }
            if let DomainKey::Project { key, .. } = domain
                && let Some(scoped) = snap.scoped_agents.iter().find(|s| {
                    s.project_key.as_deref() == Some(key.as_str())
                        && snap
                            .instances
                            .iter()
                            .any(|i| i.boot_id == s.boot_id && i.is_live)
                        && classify_boot_host_pure(snap, &s.boot_id).same_host(host)
                })
            {
                return Some(scoped.boot_id.clone());
            }
            match host {
                HostScope::LocalVm => snap.vm.boot_id.clone(),
                HostScope::RemotePeer { peer_id, .. } => snap
                    .peers
                    .iter()
                    .find(|p| p.peer_id == *peer_id)
                    .and_then(|p| p.boot_id.clone()),
                HostScope::LocalNative => None,
            }
        }
    }
}

fn push_domain_unique(domains: &mut Vec<DomainKey>, candidate: DomainKey) {
    if !domains.iter().any(|d| d.same_domain(&candidate)) {
        domains.push(candidate);
    }
}

fn sort_domains(domains: &mut [DomainKey]) {
    domains.sort_by(|a, b| {
        let rank = |d: &DomainKey| match d {
            DomainKey::Personal => 0u8,
            DomainKey::Project { .. } => 1u8,
            DomainKey::Boot { .. } => 2u8,
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase()))
    });
}

/// Count open workspace tiles belonging to `scope`.
pub(crate) fn count_open_tiles_for_scope(snap: &ScopeSnapshot, scope: &MachineScope) -> usize {
    snap.open_targets
        .iter()
        .filter(|t| target_owned_by_scope(snap, t, scope))
        .count()
}

/// Active domain rows `(domain, open_tile_count)` for a single host section.
pub(crate) fn collect_active_domains_for_host(
    snap: &ScopeSnapshot,
    host: &HostScope,
    active_scope: &MachineScope,
    include_personal: bool,
) -> Vec<(DomainKey, usize)> {
    let mut domains = Vec::new();
    if include_personal {
        domains.push(DomainKey::Personal);
    }

    for target in &snap.open_targets {
        if let Some((t_host, t_domain)) = classify_target_pure(snap, target)
            && t_host.same_host(host)
        {
            push_domain_unique(&mut domains, t_domain);
        }
    }

    for scoped in &snap.scoped_agents {
        if let Some(pk) = &scoped.project_key
            && snap.instances.iter().any(|i| i.boot_id == scoped.boot_id)
            && classify_boot_host_pure(snap, &scoped.boot_id).same_host(host)
        {
            push_domain_unique(
                &mut domains,
                DomainKey::Project {
                    key: pk.clone(),
                    label: project_label_in(snap, pk),
                },
            );
        }
    }

    for inst in &snap.instances {
        let (i_host, i_domain) =
            classify_boot_domain_pure(snap, &inst.boot_id, Some(&inst.agent_path));
        if i_host.same_host(host) {
            push_domain_unique(&mut domains, i_domain);
        }
    }

    if let MachineScope::Domain {
        host: sel_host,
        domain: sel_domain,
    } = active_scope
        && sel_host.same_host(host)
    {
        push_domain_unique(&mut domains, sel_domain.clone());
    }

    sort_domains(&mut domains);

    domains
        .into_iter()
        .map(|domain| {
            let scope = MachineScope::Domain {
                host: host.clone(),
                domain: domain.clone(),
            };
            let open_tiles = count_open_tiles_for_scope(snap, &scope);
            (domain, open_tiles)
        })
        .collect()
}
