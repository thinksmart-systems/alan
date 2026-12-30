//! Canonical Workstation Read Root boot activation for [`HostBootConfig`].
//!
//! Automatically projects the configured Workstation Read Root (`/mnt/workstation`, read-only,
//! under the full Two-Layer Secret Guard) onto `Personal` Root on canonical Workstation Host
//! boots while keeping `--isolated`, `--ephemeral`, app-isolated, and test-ephemeral boots
//! default-invisible unless explicitly opted in.

use std::path::PathBuf;
use std::sync::Arc;

use alan_service_manager::HostMountExport;
use anyhow::Result;

use crate::host_mounts::workstation::{
    WorkstationConfig, export_workstation_read_root, resolve_workstation_read_root,
};
use crate::paths::{HostStorePaths, SystemStorePaths};
use crate::{HostBootConfig, HostOwnerKind};

/// Controls whether `/mnt/workstation` is activated during [`HostBootConfig`] boot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkstationReadRootBootMode {
    /// Never auto-mount `/mnt/workstation` (`ephemeral`, app-isolated, or explicitly opted out).
    #[default]
    Disabled,
    /// Load `Host Store/workstation.toml` on canonical Workstation Host boots (automatically
    /// suppressed for `HostOwnerKind::Isolated` or `ephemeral_rollout == true`).
    CanonicalHostConfig,
    /// Explicit Workstation configuration (used by tests or programmatic callers; still
    /// suppressed when `HostOwnerKind::Isolated` or `ephemeral_rollout == true`).
    Explicit {
        config: WorkstationConfig,
        home_dir: Option<PathBuf>,
    },
}

impl HostBootConfig {
    /// Override the Workstation Read Root configuration for this Host boot.
    ///
    /// Remains suppressed if `owner_kind == HostOwnerKind::Isolated` or `ephemeral_rollout == true`.
    pub fn with_workstation_config(mut self, config: WorkstationConfig) -> Self {
        self.workstation_read_root = WorkstationReadRootBootMode::Explicit {
            config,
            home_dir: None,
        };
        self
    }

    /// Override the Workstation Read Root configuration together with an explicit home directory
    /// (intended for isolated Workstation integration tests without touching real `$HOME`).
    ///
    /// Remains suppressed if `owner_kind == HostOwnerKind::Isolated` or `ephemeral_rollout == true`.
    pub fn with_workstation_config_for_home(
        mut self,
        config: WorkstationConfig,
        home_dir: PathBuf,
    ) -> Self {
        self.workstation_read_root = WorkstationReadRootBootMode::Explicit {
            config,
            home_dir: Some(home_dir),
        };
        self
    }

    /// Disable automatic `/mnt/workstation` mounting for this Host boot.
    pub fn without_workstation_read_root(mut self) -> Self {
        self.workstation_read_root = WorkstationReadRootBootMode::Disabled;
        self
    }
}

pub(super) fn prepare_workstation_read_root(
    mode: &WorkstationReadRootBootMode,
    owner_kind: HostOwnerKind,
    ephemeral_rollout: bool,
    host_store: Option<&HostStorePaths>,
    system_store: Option<&SystemStorePaths>,
) -> Result<Option<Arc<dyn HostMountExport>>> {
    if owner_kind == HostOwnerKind::Isolated || ephemeral_rollout {
        return Ok(None);
    }

    let (config, home_override) = match mode {
        WorkstationReadRootBootMode::Disabled => return Ok(None),
        WorkstationReadRootBootMode::CanonicalHostConfig => {
            let config = match host_store {
                Some(store) => WorkstationConfig::load_from_path(&store.workstation_config())?,
                None => WorkstationConfig::default(),
            };
            (config, None)
        }
        WorkstationReadRootBootMode::Explicit { config, home_dir } => {
            (config.clone(), home_dir.as_deref())
        }
    };

    let mut store_exclusions = Vec::new();
    if let Some(system) = system_store {
        store_exclusions.push(system.root.clone());
    }
    if let Some(host) = host_store
        && let Some(root) = host.credentials.parent()
    {
        store_exclusions.push(root.to_path_buf());
    }

    let Some(resolved) =
        resolve_workstation_read_root(&config.read_root, home_override, &store_exclusions)?
    else {
        return Ok(None);
    };

    let export = export_workstation_read_root(&resolved)?;
    Ok(Some(export))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_mounts::workstation::WorkstationReadRootConfig;

    #[test]
    fn canonical_host_config_loads_workstation_toml_and_respects_isolation_flags() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(home.join("Developer")).unwrap();
        let host_store = HostStorePaths::from_root(&temp.path().join("Host Store")).unwrap();
        let system_store = SystemStorePaths::from_root(&temp.path().join("System Store")).unwrap();

        // Narrowed config persisted in `Host Store/workstation.toml` loads on CanonicalHostConfig.
        let narrowed = WorkstationConfig {
            read_root: WorkstationReadRootConfig {
                enabled: true,
                path: Some(home.join("Developer")),
                allowed_subpaths: Vec::new(),
                extra_denylist: Vec::new(),
            },
        };
        narrowed
            .save_to_path(&host_store.workstation_config())
            .unwrap();

        let export = prepare_workstation_read_root(
            &WorkstationReadRootBootMode::CanonicalHostConfig,
            HostOwnerKind::Cli,
            false,
            Some(&host_store),
            Some(&system_store),
        )
        .unwrap();
        assert!(export.is_some());

        // Isolated or ephemeral boots suppress activation even when workstation.toml enables it.
        assert!(
            prepare_workstation_read_root(
                &WorkstationReadRootBootMode::CanonicalHostConfig,
                HostOwnerKind::Isolated,
                false,
                Some(&host_store),
                Some(&system_store),
            )
            .unwrap()
            .is_none()
        );
        assert!(
            prepare_workstation_read_root(
                &WorkstationReadRootBootMode::CanonicalHostConfig,
                HostOwnerKind::Cli,
                true,
                Some(&host_store),
                Some(&system_store),
            )
            .unwrap()
            .is_none()
        );

        // Disabled config returns Ok(None).
        WorkstationConfig::disabled()
            .save_to_path(&host_store.workstation_config())
            .unwrap();
        assert!(
            prepare_workstation_read_root(
                &WorkstationReadRootBootMode::CanonicalHostConfig,
                HostOwnerKind::Cli,
                false,
                Some(&host_store),
                Some(&system_store),
            )
            .unwrap()
            .is_none()
        );

        // Symlinked `workstation.toml` fails closed.
        let outside = temp.path().join("outside.toml");
        std::fs::write(&outside, "[read_root]\nenabled = true\n").unwrap();
        std::fs::remove_file(host_store.workstation_config()).unwrap();
        std::os::unix::fs::symlink(&outside, host_store.workstation_config()).unwrap();
        assert!(
            prepare_workstation_read_root(
                &WorkstationReadRootBootMode::CanonicalHostConfig,
                HostOwnerKind::Cli,
                false,
                Some(&host_store),
                Some(&system_store),
            )
            .is_err()
        );
    }
}
