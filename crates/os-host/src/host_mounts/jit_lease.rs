//! Host-side zero-prompt JIT Read-Only Lease subtree derivation and projection validation.
//!
//! Keeps all raw Host OS paths inside `alan-os-host`: given `Personal` Root's active
//! `/mnt/workstation` [`NativeHostMountExport`] and validated relative segments, derives a
//! strictly read-only [`HostMountExport`] confined within the Workstation Read Root under the
//! full Two-Layer Secret Guard (Layer 1 structural exclusions + extra Workstation denylist +
//! Layer 2 filename redaction) and checks native Tool sandbox non-overlap.

use std::sync::Arc;

use alan_agent_engine::tools::PROTECTED_SUBPATHS;
use alan_ap::ErrorCode;
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use alan_service_manager::{HostMountAccess, HostMountExport, HostMountToolProjection};
use anyhow::{Context, Result};

use super::secret_guard::ensure_host_path_not_layer1_excluded;
use super::{NativeHostMountExport, NativeToolMount, canonical_host_path, shell_sandbox};

/// Derive a strictly read-only, Secret-Guard-enforced subtree export beneath an active
/// Workstation Read Root export.
///
/// Fails closed on:
/// - non-Workstation exports or retargeted/revoked Workstation Read Roots (`NoAccess`)
/// - invalid relative path components (`BadRequest`)
/// - Layer 1 structural exclusions, extra Workstation denylist entries, or symlinks escaping
///   the active Workstation Read Root (`NoAccess`)
/// - Layer 2 secret-named files (`SecretRedacted`)
/// - missing targets (`NotFound`) or regular files (`NotDirectory`)
pub(super) fn derive_workstation_read_only_subtree(
    parent: &NativeHostMountExport,
    namespace_path: &str,
    relative_path: &[String],
) -> std::result::Result<Arc<dyn HostMountExport>, ErrorCode> {
    if !parent.workstation_read_root || !parent.root_is_current() {
        return Err(ErrorCode::NoAccess);
    }

    let mut lexical_target = parent.host_path.clone();
    for segment in relative_path {
        if segment.is_empty()
            || matches!(segment.as_str(), "." | "..")
            || segment.contains(['/', '\\', '\0', '\n', '\r'])
        {
            return Err(ErrorCode::BadRequest);
        }
        lexical_target.push(segment);
    }

    if !relative_path.is_empty() {
        if parent.tree.is_layer1_excluded(relative_path) {
            return Err(ErrorCode::NoAccess);
        }
        if parent.tree.is_layer2_redacted(relative_path)
            || relative_path
                .last()
                .is_some_and(|name| alan_hostfs::is_layer2_secret_filename(name))
        {
            return Err(ErrorCode::SecretRedacted);
        }
    }

    if ensure_host_path_not_layer1_excluded(&lexical_target, &parent.extra_read_denylist).is_err() {
        return Err(ErrorCode::NoAccess);
    }

    let symlink_meta = match std::fs::symlink_metadata(&lexical_target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(ErrorCode::NotFound),
        Err(_) => return Err(ErrorCode::NoAccess),
    };

    let canonical = match canonical_host_path(&lexical_target) {
        Ok(path) => path,
        Err(err) => {
            if !symlink_meta.file_type().is_symlink()
                && err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(ErrorCode::NotFound);
            }
            return Err(ErrorCode::NoAccess);
        }
    };

    // Reject symlinks escaping outside Personal Root's active Workstation Read Root.
    let Ok(canonical_suffix) = canonical.strip_prefix(&parent.host_path) else {
        return Err(ErrorCode::NoAccess);
    };
    let canonical_rel: Vec<String> = canonical_suffix
        .components()
        .filter_map(|component| component.as_os_str().to_str().map(str::to_string))
        .collect();

    if ensure_host_path_not_layer1_excluded(&canonical, &parent.extra_read_denylist).is_err() {
        return Err(ErrorCode::NoAccess);
    }
    if !canonical_rel.is_empty() {
        if parent.tree.is_layer1_excluded(&canonical_rel) {
            return Err(ErrorCode::NoAccess);
        }
        if parent.tree.is_layer2_redacted(&canonical_rel)
            || canonical_rel
                .last()
                .is_some_and(|name| alan_hostfs::is_layer2_secret_filename(name))
        {
            return Err(ErrorCode::SecretRedacted);
        }
    }

    if !canonical.is_dir() {
        return Err(ErrorCode::NotDirectory);
    }

    let policy =
        HostDirPolicy::for_host_mount(&canonical, &parent.extra_read_denylist, PROTECTED_SUBPATHS);
    let tree = HostDirFs::new(&canonical, HostDirAccess::ReadOnly)
        .map(|fs| fs.with_policy(policy))
        .map_err(|err| {
            tracing::warn!(
                namespace_path,
                %err,
                "failed to open derived JIT Read-Only Lease HostDirFs"
            );
            ErrorCode::NoAccess
        })?;

    Ok(Arc::new(NativeHostMountExport {
        tree: Arc::new(tree),
        host_path: canonical,
        maximum_access: HostMountAccess::ReadOnly,
        staged_workspace: false,
        workstation_read_root: false,
        workstation_is_default_home: false,
        extra_read_denylist: parent.extra_read_denylist.clone(),
    }))
}

/// Validate that projecting `candidate` alongside `existing` preserves native Tool sandbox
/// non-overlap guarantees without mutating any live state.
pub(super) fn validate_additional_projection(
    existing: &[HostMountToolProjection],
    candidate: &HostMountToolProjection,
) -> Result<()> {
    let mut mounts = Vec::with_capacity(existing.len() + 1);
    for projection in existing.iter().chain(std::iter::once(candidate)) {
        let export = projection
            .export()
            .as_any()
            .downcast_ref::<NativeHostMountExport>()
            .context("Host Mount export was not produced by the native Host adapter")?;
        anyhow::ensure!(
            export.maximum_access == HostMountAccess::ReadWrite
                || projection.access == HostMountAccess::ReadOnly,
            "Host Mount Tool authority cannot amplify export access"
        );
        anyhow::ensure!(
            export.root_is_current(),
            "Host Mount backing changed or is unavailable at {}",
            projection.namespace_path.display()
        );
        mounts.push(NativeToolMount {
            namespace_path: projection.namespace_path.clone(),
            host_path: export.host_path.clone(),
            access: projection.access,
            staged_workspace: export.staged_workspace,
            workstation_read_root: export.workstation_read_root,
            extra_read_denylist: export.extra_read_denylist.clone(),
        });
    }
    shell_sandbox::validate_native_tool_mounts(&mounts)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::host_mounts::workstation::{
        WorkstationReadRootConfig, export_workstation_read_root, resolve_workstation_read_root,
    };
    use alan_ap::{Fid, OpenMode, Request};

    #[tokio::test]
    async fn derived_subtree_enforces_symlink_containment_layer1_extra_denylist_and_layer2() {
        let outer = tempfile::tempdir().unwrap();
        let outside_dir = outer.path().join("outside");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("secret.txt"), "OUTSIDE\n").unwrap();

        let home = outer.path().join("home");
        std::fs::create_dir_all(home.join("Developer/alpha")).unwrap();
        std::fs::write(home.join("Developer/alpha/lib.rs"), "pub fn alpha() {}\n").unwrap();
        std::fs::write(home.join("Developer/alpha/.env"), "TOKEN=topsecret\n").unwrap();
        std::fs::write(home.join("Developer/alpha/private.key"), "KEY\n").unwrap();
        std::fs::create_dir_all(home.join("Developer/private-vault")).unwrap();
        std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, home.join("Developer/escape-link")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("Developer/ssh-link")).unwrap();

        let resolved = resolve_workstation_read_root(
            &WorkstationReadRootConfig {
                enabled: true,
                path: None,
                extra_denylist: vec![PathBuf::from("Developer/private-vault")],
            },
            Some(&home),
            &[],
        )
        .unwrap()
        .unwrap();
        let ws_export = export_workstation_read_root(&resolved).unwrap();

        // Layer 1, extra_denylist, and escaping symlinks fail closed with NoAccess.
        for blocked in [
            vec!["Library".to_string()],
            vec!["Library".to_string(), "Keychains".to_string()],
            vec![".ssh".to_string()],
            vec!["Developer".to_string(), "private-vault".to_string()],
            vec!["Developer".to_string(), "escape-link".to_string()],
            vec!["Developer".to_string(), "ssh-link".to_string()],
        ] {
            assert_eq!(
                ws_export
                    .derive_workstation_read_only_subtree("/mnt/workstation/blocked", &blocked)
                    .unwrap_err(),
                ErrorCode::NoAccess,
                "{blocked:?} must fail closed"
            );
        }

        // Layer 2 file fails as SecretRedacted; regular file fails as NotDirectory; missing is NotFound.
        assert_eq!(
            ws_export
                .derive_workstation_read_only_subtree(
                    "/mnt/workstation/Developer/alpha/.env",
                    &["Developer".into(), "alpha".into(), ".env".into()],
                )
                .unwrap_err(),
            ErrorCode::SecretRedacted
        );
        assert_eq!(
            ws_export
                .derive_workstation_read_only_subtree(
                    "/mnt/workstation/Developer/alpha/lib.rs",
                    &["Developer".into(), "alpha".into(), "lib.rs".into()],
                )
                .unwrap_err(),
            ErrorCode::NotDirectory
        );
        assert_eq!(
            ws_export
                .derive_workstation_read_only_subtree(
                    "/mnt/workstation/Developer/missing",
                    &["Developer".into(), "missing".into()],
                )
                .unwrap_err(),
            ErrorCode::NotFound
        );

        // Clean sibling repo derives strictly read-only with Layer 2 still SecretRedacted.
        let leased = ws_export
            .derive_workstation_read_only_subtree(
                "/mnt/workstation/Developer/alpha",
                &["Developer".into(), "alpha".into()],
            )
            .unwrap();
        let tree = leased.file_tree_for_process(42);
        tree.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["lib.rs".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            tree.call(Request::Open {
                fid: Fid::new(1),
                mode: OpenMode::Write,
            })
            .await,
            Err(ErrorCode::NoAccess)
        );
        tree.call(Request::Clunk { fid: Fid::new(1) })
            .await
            .unwrap();

        tree.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(2),
            names: vec![".env".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            tree.call(Request::Open {
                fid: Fid::new(2),
                mode: OpenMode::Read,
            })
            .await,
            Err(ErrorCode::SecretRedacted)
        );
        tree.call(Request::Clunk { fid: Fid::new(2) })
            .await
            .unwrap();
    }
}
