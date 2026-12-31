//! Structured non-destructive Namespace & Machine Switcher (Model A).
//!
//! Projects active Local Host-Native, Local VM Workstation, and Alan Anywhere
//! remote scopes purely from existing [`crate::state::Store`] state with zero
//! new backend protocol and zero destructive side effects on hidden scopes.

mod empty_banner;
mod projection;
mod store_bridge;
#[cfg(test)]
mod tests;
mod ui;

pub(crate) use empty_banner::empty_scope_banner;
pub(crate) use store_bridge::{
    ScopeMatcher, active_scope_telemetry, host_badge_for_target, new_environment_for_scope,
    preferred_boot_for_scope, tile_matches_scope,
};
#[cfg(test)]
pub(crate) use ui::select_scope;
pub(crate) use ui::{switcher_capsule, switcher_popover};

/// Machine or workstation host owning a live Alan boot or workspace target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HostScope {
    LocalNative,
    LocalVm,
    RemotePeer { peer_id: String, label: String },
}

impl HostScope {
    /// Identity comparison ignoring refreshed display labels on remote peers.
    pub(crate) fn same_host(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::LocalNative, Self::LocalNative) | (Self::LocalVm, Self::LocalVm) => true,
            (Self::RemotePeer { peer_id: a, .. }, Self::RemotePeer { peer_id: b, .. }) => a == b,
            _ => false,
        }
    }

    pub(crate) fn short_label(&self, local_device_label: &str) -> String {
        match self {
            Self::LocalNative => format!("This {local_device_label}"),
            Self::LocalVm => "Local VM".to_string(),
            Self::RemotePeer { label, .. } => label.clone(),
        }
    }
}

/// Namespace domain within a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DomainKey {
    Personal,
    Project { key: String, label: String },
    Boot { boot_id: String, label: String },
}

impl DomainKey {
    /// Identity comparison ignoring refreshed display labels.
    pub(crate) fn same_domain(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Personal, Self::Personal) => true,
            (Self::Project { key: a, .. }, Self::Project { key: b, .. }) => a == b,
            (Self::Boot { boot_id: a, .. }, Self::Boot { boot_id: b, .. }) => a == b,
            _ => false,
        }
    }

    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Personal => "Personal",
            Self::Project { label, .. } | Self::Boot { label, .. } => label.as_str(),
        }
    }
}

/// Active non-destructive scope filter applied to the horizontal workspace and Dock.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum NamespaceScope {
    #[default]
    All,
    Host(HostScope),
    Domain {
        host: HostScope,
        domain: DomainKey,
    },
}

impl NamespaceScope {
    pub(crate) fn same_scope(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::All, Self::All) => true,
            (Self::Host(a), Self::Host(b)) => a.same_host(b),
            (
                Self::Domain {
                    host: ha,
                    domain: da,
                },
                Self::Domain {
                    host: hb,
                    domain: db,
                },
            ) => ha.same_host(hb) && da.same_domain(db),
            _ => false,
        }
    }
}

/// Truthful semantic status dot tone used in the switcher capsule and popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeDotTone {
    /// Online, running, or direct QUIC attachment (`ink::run`).
    Run,
    /// Connecting, reconnecting, relayed, or in-flight VM mutation (`ink::wait`).
    Wait,
    /// Fail-closed VM unavailable or remote offline error (`ink::danger`).
    Danger,
    /// Stopped VM or detached peer (`ink::muted`).
    Muted,
}

/// Truthful connection state of a paired Alan Anywhere peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerConnectionState {
    Direct,
    Relay,
    Attached,
    Connecting,
    Reconnecting,
    Offline,
    Detached,
}

impl PeerConnectionState {
    pub(crate) fn status_label(self, inbound_connected: bool) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Attached => "Attached",
            Self::Relay => "Relay",
            Self::Connecting => "Connecting…",
            Self::Reconnecting => "Reconnecting…",
            Self::Offline => "Offline",
            Self::Detached if inbound_connected => "Online",
            Self::Detached => "Offline",
        }
    }

    pub(crate) fn dot_tone(self, inbound_connected: bool) -> ScopeDotTone {
        match self {
            Self::Direct | Self::Attached => ScopeDotTone::Run,
            Self::Relay | Self::Connecting | Self::Reconnecting => ScopeDotTone::Wait,
            Self::Offline => ScopeDotTone::Danger,
            Self::Detached if inbound_connected => ScopeDotTone::Run,
            Self::Detached => ScopeDotTone::Muted,
        }
    }
    pub(crate) fn is_attached_or_linking(self) -> bool {
        matches!(
            self,
            Self::Attached | Self::Direct | Self::Relay | Self::Connecting | Self::Reconnecting
        )
    }
}
