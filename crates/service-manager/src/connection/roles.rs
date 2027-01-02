//! Runtime role projection (ADR-0065 §4, Slice 4.3).
//!
//! A role target (`accounts/<account>/call/<model>` or `pools/<pool>`) is
//! projected into a Process namespace by mounting a [`SubtreeFs`] re-rooted at
//! that target onto `/mnt/llm/<role>`. Switching a role is a rebind; withholding
//! a capability is the *omission* of that mount (the path then resolves inside
//! the shared `/mnt/llm` tree, where role names do not exist → `NotFound`).

use std::sync::Arc;

use alan_kernel::{Access, LiveNamespace};
use alan_llmfs::SubtreeFs;

/// Role handles admitted for one Agent Process.
#[derive(Clone, Default)]
pub(crate) struct RoleMounts {
    llmfs: Option<Arc<alan_llmfs::LlmFs>>,
    roles: Vec<(
        &'static str,
        String,
        Option<alan_llm::ReasoningEffort>,
        Access,
    )>,
    root_owned: bool,
    synced_epoch: u64,
}

impl RoleMounts {
    pub(crate) fn root(
        llmfs: Arc<alan_llmfs::LlmFs>,
        configured: &super::store::RolesFile,
    ) -> Self {
        Self {
            llmfs: Some(llmfs),
            roles: project_roles(configured),
            root_owned: true,
            synced_epoch: 0,
        }
    }

    /// Whether an explicit Connection reload can update this Process's roles.
    pub(crate) fn needs_root_reload_sync(&self, reload_epoch: u64) -> bool {
        self.root_owned && self.synced_epoch != reload_epoch
    }

    /// Apply the configured roles after an explicit reload of the Root's Connections.
    pub(crate) fn sync_root_after_reload(
        &mut self,
        namespace: &LiveNamespace,
        llmfs: Arc<alan_llmfs::LlmFs>,
        configured: &super::store::RolesFile,
        reload_epoch: u64,
    ) {
        if !self.needs_root_reload_sync(reload_epoch) {
            return;
        }
        self.roles = project_roles(configured);
        self.llmfs = Some(llmfs);
        self.synced_epoch = reload_epoch;
        self.mount(namespace);
    }

    #[cfg(test)]
    pub(crate) fn default_target(&self) -> Option<&str> {
        self.default_role().map(|(target, _)| target)
    }

    pub(crate) fn default_role(&self) -> Option<(&str, Option<alan_llm::ReasoningEffort>)> {
        self.roles
            .iter()
            .find(|(role, _, _, access)| *role == "default" && *access == Access::ReadWrite)
            .map(|(_, target, effort, _)| (target.as_str(), *effort))
    }

    /// Stop syncing this Process's role binds on future global reloads once it makes a local switch.
    pub(crate) fn detach_from_root_reload(&mut self) {
        self.root_owned = false;
    }

    pub(crate) fn rebind_default(
        &mut self,
        namespace: &LiveNamespace,
        llmfs: Arc<alan_llmfs::LlmFs>,
        target: &super::store::RoleTarget,
    ) {
        let Some((_, current, effort, access)) = self
            .roles
            .iter_mut()
            .find(|(role, _, _, _)| *role == "default")
        else {
            return;
        };
        current.clone_from(&target.target);
        *effort = target.reasoning_effort;
        let view = SubtreeFs::new(
            Arc::new(
                llmfs
                    .operation_view()
                    .with_default_reasoning_effort(*effort),
            ),
            current,
        );
        namespace.replace_mount(
            "/mnt/llm/default",
            alan_ap::InProcessTransport::new(Arc::new(view)),
            *access,
        );
    }

    pub(crate) fn narrow(&self, child: &alan_kernel::Namespace) -> Self {
        let roles = self
            .roles
            .iter()
            .filter_map(|(role, target, effort, parent_access)| {
                let granted = child.resolve(&format!("/mnt/llm/{role}")).ok()?;
                if !granted.rel.is_empty() {
                    return None;
                }
                let access =
                    if granted.access == Access::ReadOnly || *parent_access == Access::ReadOnly {
                        Access::ReadOnly
                    } else {
                        Access::ReadWrite
                    };
                Some((*role, target.clone(), *effort, access))
            })
            .collect();
        Self {
            llmfs: self.llmfs.clone(),
            roles,
            root_owned: false,
            synced_epoch: self.synced_epoch,
        }
    }

    pub(crate) fn mount(&self, namespace: &LiveNamespace) {
        for role in super::store::ROLE_NAMES {
            namespace.unmount(&format!("/mnt/llm/{role}"));
        }
        if let Some(llmfs) = self.llmfs.as_ref() {
            for (role, target, effort, access) in &self.roles {
                let view = SubtreeFs::new(
                    Arc::new(
                        llmfs
                            .operation_view()
                            .with_default_reasoning_effort(*effort),
                    ),
                    target,
                );
                namespace.replace_mount(
                    &format!("/mnt/llm/{role}"),
                    alan_ap::InProcessTransport::new(Arc::new(view)),
                    *access,
                );
            }
        }
    }
}

fn project_roles(
    configured: &super::store::RolesFile,
) -> Vec<(
    &'static str,
    String,
    Option<alan_llm::ReasoningEffort>,
    Access,
)> {
    super::store::ROLE_NAMES
        .into_iter()
        .filter_map(|role| {
            let role_target = configured.get(role)?;
            let target = &role_target.target;
            let path = match target.split_once("/call/") {
                Some((account, model))
                    if account.starts_with("accounts/") && model.contains('/') =>
                {
                    super::store::RoleTarget::account_call(
                        account.trim_start_matches("accounts/"),
                        model,
                    )
                    .target
                }
                _ => target.clone(),
            };
            Some((role, path, role_target.reasoning_effort, Access::ReadWrite))
        })
        .collect()
}

pub(crate) fn apply_role_binds(
    namespace: &LiveNamespace,
    llmfs: Arc<alan_llmfs::LlmFs>,
    roles: &super::store::RolesFile,
) {
    RoleMounts::root(llmfs, roles).mount(namespace);
}

#[cfg(test)]
#[path = "roles_tests.rs"]
mod tests;
