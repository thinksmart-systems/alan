use super::*;

impl Store {
    /// True when `Alan.app` currently owns the single canonical `alan host serve` child.
    pub fn owns_canonical_host(&self) -> bool {
        self.canonical_host.with(|h| h.is_some())
    }

    /// Return the currently attached live canonical `alan9` instance, whether owned or external.
    pub fn canonical_instance(&self) -> Option<Instance> {
        let owned_boot = self
            .canonical_host
            .with(|h| h.as_ref().map(|host| host.candidate.status.boot_id.clone()));
        self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| {
                    !matches!(i.link, Link::Lost(_))
                        && (owned_boot.as_deref() == Some(i.key()) || i.candidate.is_canonical())
                })
                .cloned()
        })
    }

    /// Attach to an already-live canonical `alan9` instance as a non-owning client.
    /// Never spawns a host automatically; host creation requires an explicit user action.
    pub fn attach_canonical_if_live(&self) {
        self.attach_live_host(true, crate::discovery::inspect_canonical);
    }

    /// The first external client may start the Host after desktop launch.
    /// Discover it without taking ownership or retargeting the active draft.
    pub(crate) fn attach_monitor_host_if_live(&self) {
        if let Some(inspect) = self
            .bridge
            .with(|bridge| bridge.as_ref().map(|b| b.inspect_canonical))
        {
            self.attach_live_host(false, inspect);
        }
    }

    pub(super) fn attach_live_host(
        &self,
        focus: bool,
        inspect: impl FnOnce() -> Result<Candidate, crate::discovery::Rejection>,
    ) {
        if crate::LAUNCH_ATTACH.get().is_some()
            || self.quitting.get_untracked()
            || self.canonical_instance().is_some()
            || self.workstation.with_untracked(|w| {
                w.placement == crate::workstation::WorkstationPlacement::LocalVm
            })
        {
            return;
        }
        if let Ok(candidate) = inspect() {
            self.attach_candidate(candidate, focus);
        }
    }
}
