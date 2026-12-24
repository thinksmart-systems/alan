//! Host-side Two-Layer Secret Guard enforcement for native Host Mount exports.
//!
//! Ensures Layer 1 structural exclusions (full `~/Library/` on macOS, CLI
//! credential trees, `.cargo/credentials*`, `.alan`, `.alan-dev`, and Alan
//! `Host Store` / `System Store`) can never be exported or saved as a Host Mount,
//! while allowing explicit single-use, non-persistent human overrides for one
//! Layer 2 secret-named file on an active mount.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{PROTECTED_SUBPATHS, SandboxSpec};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use alan_service_manager::{
    HostMountAccess, HostMountExport, HostMountGrantRecord, HostMountService,
};
use anyhow::{Context, Result, ensure};

use super::{NativeHostMountExport, canonical_host_path};

pub(crate) fn native_export_is_staged_workspace(export: &dyn HostMountExport) -> bool {
    export
        .as_any()
        .downcast_ref::<NativeHostMountExport>()
        .is_some_and(|native| native.staged_workspace && native.root_is_current())
}

/// Reject any native host directory that matches or lies inside a Layer 1
/// structural exclusion path (checking both lexical and canonical forms so
/// symlinks pointing into Layer 1 directories fail closed).
pub(crate) fn ensure_host_path_not_layer1_excluded(
    host_path: &Path,
    denylist: &[PathBuf],
) -> Result<()> {
    let lexical = lexically_normalize(host_path);
    let canonical =
        canonical_host_path(host_path).unwrap_or_else(|_| resolve_with_existing_parents(&lexical));
    for deny_path in denylist {
        let deny_lexical = lexically_normalize(deny_path);
        let deny_canonical = resolve_with_existing_parents(&deny_lexical);
        let wildcard = is_cargo_credentials_deny_path(&deny_lexical)
            || is_cargo_credentials_deny_path(&deny_canonical);
        let excluded = path_matches_layer1_deny_entry(&canonical, &deny_canonical, wildcard)
            || path_matches_layer1_deny_entry(&canonical, &deny_lexical, wildcard)
            || path_matches_layer1_deny_entry(&lexical, &deny_canonical, wildcard)
            || path_matches_layer1_deny_entry(&lexical, &deny_lexical, wildcard);
        ensure!(
            !excluded,
            "host path falls under Layer 1 Secret Guard structural exclusion and cannot be mounted"
        );
    }
    Ok(())
}

/// Complete one explicit single-use human confirmation for reading a single
/// Layer 2 `secret-redacted` file without creating a standing delegation.
pub fn approve_secret_read_override(
    service: &HostMountService,
    request_id: &str,
    actor: impl Into<String>,
) -> Result<HostMountGrantRecord> {
    service
        .pending_secret_read_override(request_id)
        .with_context(|| format!("unknown Layer 2 secret read override request `{request_id}`"))?;
    service.approve_single_use_secret_read(request_id, actor)
}

pub(crate) fn native_export(
    namespace_path: &str,
    host_path: &Path,
    access: HostMountAccess,
) -> Result<Arc<dyn HostMountExport>> {
    native_export_checked(namespace_path, host_path, access, None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExportRole {
    Standard,
    StagedWorkspace,
    WorkstationReadRoot { is_default_home: bool },
}

pub(super) fn native_export_checked(
    namespace_path: &str,
    host_path: &Path,
    access: HostMountAccess,
    validated: Option<&std::fs::File>,
) -> Result<Arc<dyn HostMountExport>> {
    native_export_with_denylist(
        namespace_path,
        host_path,
        access,
        validated,
        &SandboxSpec::default_sensitive_read_denylist(),
        ExportRole::Standard,
    )
}

/// Export a Host-staged CoW workspace clone (located under `System Store/workspaces/`).
///
/// Ancestor-only `~/Library` / `System Store` exclusions are omitted from this
/// clone's own `HostDirPolicy` root check so the staged workspace tree itself
/// remains readable, while Layer 2 filename redaction, `PROTECTED_SUBPATHS`, and
/// Seatbelt exclusions for all surrounding `~/Library` / `System Store` paths
/// remain fully enforced.
pub(crate) fn native_export_workspace(
    namespace_path: &str,
    host_path: &Path,
    access: HostMountAccess,
) -> Result<Arc<dyn HostMountExport>> {
    let canonical = canonical_host_path(host_path)?;
    let denylist: Vec<PathBuf> = SandboxSpec::default_sensitive_read_denylist()
        .into_iter()
        .filter(|deny| {
            let deny_norm = lexically_normalize(deny);
            let deny_canon = resolve_with_existing_parents(&deny_norm);
            let wildcard = is_cargo_credentials_deny_path(&deny_norm)
                || is_cargo_credentials_deny_path(&deny_canon);
            !path_matches_layer1_deny_entry(&canonical, &deny_canon, wildcard)
        })
        .collect();
    native_export_with_denylist(
        namespace_path,
        host_path,
        access,
        None,
        &denylist,
        ExportRole::StagedWorkspace,
    )
}

/// Export the read-only Workstation Read Root (`/mnt/workstation`) under the full Two-Layer
/// Secret Guard plus any configured extra Layer 1 denylist entries.
pub(super) fn native_export_workstation(
    namespace_path: &str,
    host_path: &Path,
    denylist: &[PathBuf],
    is_default_home_root: bool,
) -> Result<Arc<dyn HostMountExport>> {
    native_export_with_denylist(
        namespace_path,
        host_path,
        HostMountAccess::ReadOnly,
        None,
        denylist,
        ExportRole::WorkstationReadRoot {
            is_default_home: is_default_home_root,
        },
    )
}

pub(super) fn native_export_with_denylist(
    namespace_path: &str,
    host_path: &Path,
    access: HostMountAccess,
    validated: Option<&std::fs::File>,
    denylist: &[PathBuf],
    role: ExportRole,
) -> Result<Arc<dyn HostMountExport>> {
    let staged_workspace = matches!(role, ExportRole::StagedWorkspace);
    let (workstation_read_root, workstation_is_default_home) = match role {
        ExportRole::WorkstationReadRoot { is_default_home } => (true, is_default_home),
        ExportRole::Standard | ExportRole::StagedWorkspace => (false, false),
    };
    if !staged_workspace {
        ensure_host_path_not_layer1_excluded(host_path, denylist)?;
    }
    let access_mode = match access {
        HostMountAccess::ReadOnly => HostDirAccess::ReadOnly,
        HostMountAccess::ReadWrite => HostDirAccess::ReadWrite,
    };
    let host_path = canonical_host_path(host_path)?;
    let policy = HostDirPolicy::for_host_mount(&host_path, denylist, PROTECTED_SUBPATHS);
    let tree = Arc::new(
        HostDirFs::new(&host_path, access_mode)
            .map(|fs| fs.with_policy(policy))
            .with_context(|| {
                format!(
                    "failed to export host directory {} at {namespace_path}",
                    host_path.display()
                )
            })?,
    );
    if let Some(directory) = validated {
        ensure!(
            tree.root_matches(&directory.metadata()?),
            "saved grant directory changed before activation"
        );
    }
    let extra_read_denylist = if workstation_read_root {
        denylist.to_vec()
    } else {
        Vec::new()
    };
    Ok(Arc::new(NativeHostMountExport {
        tree,
        host_path,
        maximum_access: access,
        staged_workspace,
        workstation_read_root,
        workstation_is_default_home,
        extra_read_denylist,
    }))
}

fn lexically_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn resolve_with_existing_parents(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut tail = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut canonical_parent) = std::fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                canonical_parent.push(part);
            }
            return canonical_parent;
        }
        current = parent;
    }
    path.to_path_buf()
}

fn component_matches(expected: &str, actual: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        expected.eq_ignore_ascii_case(actual)
    }
    #[cfg(not(target_os = "macos"))]
    {
        expected == actual
    }
}

fn component_starts_with(prefix: &str, actual: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        actual
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    }
    #[cfg(not(target_os = "macos"))]
    {
        actual.starts_with(prefix)
    }
}

fn is_cargo_credentials_deny_path(deny: &Path) -> bool {
    let deny_parts: Vec<&str> = deny
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    deny_parts.len() >= 2
        && component_matches(".cargo", deny_parts[deny_parts.len() - 2])
        && component_matches("credentials", deny_parts[deny_parts.len() - 1])
}

fn path_matches_layer1_deny_entry(path: &Path, deny: &Path, wildcard_tail: bool) -> bool {
    let path_parts: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    let deny_parts: Vec<&str> = deny
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    if path.is_absolute() != deny.is_absolute()
        || deny_parts.is_empty()
        || path_parts.len() < deny_parts.len()
    {
        return false;
    }
    let cargo_credentials_wildcard = wildcard_tail
        || (deny_parts.len() >= 2
            && component_matches(".cargo", deny_parts[deny_parts.len() - 2])
            && component_matches("credentials", deny_parts[deny_parts.len() - 1]));
    deny_parts.iter().enumerate().all(|(idx, expected)| {
        let actual = path_parts[idx];
        if cargo_credentials_wildcard && idx + 1 == deny_parts.len() {
            component_starts_with(expected, actual)
        } else {
            component_matches(expected, actual)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_mounts::{NativeHostMountExportAdapter, approve_host_mount};
    use alan_agent_engine::tools::{SandboxSpec, ToolExecutionAuthority, ToolExecutionBinding};
    use alan_ap::{ErrorCode, Fid, InProcessTransport, OpenMode, Request, Response};
    use alan_kernel::{LiveNamespace, MountFs, Namespace, Pid};

    #[test]
    fn layer2_filename_matcher_matches_between_hostfs_and_sandbox_spec() {
        for sample in [
            ".env",
            ".ENV",
            ".env.local",
            ".env.production",
            ".env.example",
            ".env.sample",
            ".env.template",
            ".env.example.local",
            "cert.pem",
            "private.key",
            "bundle.p12",
            "credentials.json",
            "gcp_credentials.json",
            "service-account-credentials-prod.JSON",
            "config.json",
            "README.md",
            "Cargo.toml",
            "my.env",
        ] {
            assert_eq!(
                alan_hostfs::is_layer2_secret_filename(sample),
                SandboxSpec::is_layer2_secret_filename(sample),
                "Layer 2 parity mismatch for {sample}"
            );
        }
    }

    #[test]
    fn layer1_host_path_exclusions_block_direct_descendant_and_symlink_exports() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
        std::fs::create_dir_all(home.join("Library/Application Support/Alan/Host Store")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::create_dir_all(home.join("Developer/project")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("innocent_link")).unwrap();
        std::os::unix::fs::symlink(
            home.join("Library/Keychains"),
            home.join("Developer/keychain_link"),
        )
        .unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(home);

        for blocked in [
            home.join("Library"),
            home.join("Library/Keychains"),
            home.join("Library/Application Support/Alan/Host Store"),
            home.join(".ssh"),
            home.join(".aws"),
            home.join(".cargo/credentials.bak"),
            home.join("innocent_link"),
            home.join("innocent_link/nonexistent_subdir"),
            home.join("Developer/keychain_link"),
        ] {
            assert!(
                ensure_host_path_not_layer1_excluded(&blocked, &denylist).is_err(),
                "{} must be rejected fail-closed as Layer 1",
                blocked.display()
            );
            if blocked.is_dir() {
                assert!(
                    native_export_with_denylist(
                        "/mnt/library",
                        &blocked,
                        HostMountAccess::ReadOnly,
                        None,
                        &denylist,
                        ExportRole::Standard,
                    )
                    .is_err(),
                    "{} export must be rejected fail-closed as Layer 1 even under /mnt/library",
                    blocked.display()
                );
            }
        }

        // Mounting `$HOME` itself or `~/Developer/project` succeeds while enforcing Layer 1 inside.
        assert!(
            native_export_with_denylist(
                "/mnt/workstation",
                home,
                HostMountAccess::ReadOnly,
                None,
                &denylist,
                ExportRole::WorkstationReadRoot {
                    is_default_home: true,
                },
            )
            .is_ok()
        );
        assert!(
            native_export_with_denylist(
                "/mnt/project",
                &home.join("Developer/project"),
                HostMountAccess::ReadWrite,
                None,
                &denylist,
                ExportRole::Standard,
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn end_to_end_secret_guard_enforces_layer1_and_single_use_layer2_yield_override() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
        std::fs::write(home.join("Library/Keychains/login.keychain"), "KEYCHAIN").unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "SSH_SECRET").unwrap();
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::write(home.join(".cargo/credentials.toml"), "CARGO_SECRET").unwrap();
        std::fs::write(home.join(".cargo/config.toml"), "[net]\n").unwrap();
        std::fs::create_dir_all(home.join("repo")).unwrap();
        std::fs::write(home.join("repo/.env"), "DB_PASSWORD=topsecret\n").unwrap();
        std::fs::write(home.join("repo/.env.example"), "DB_PASSWORD=placeholder\n").unwrap();
        std::fs::write(home.join("repo/private.key"), "PRIVATE_KEY\n").unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(home);
        let workstation_export = native_export_with_denylist(
            "/mnt/workstation",
            home,
            HostMountAccess::ReadOnly,
            None,
            &denylist,
            ExportRole::WorkstationReadRoot {
                is_default_home: true,
            },
        )
        .unwrap();
        let direct_tree = workstation_export.file_tree();

        let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
        let ns = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(7), ns.clone());
        service
            .grant_direct_with_scopes(
                Pid::new(7),
                "workstation".to_string(),
                "Workstation".to_string(),
                "/mnt/workstation".to_string(),
                HostMountAccess::ReadOnly,
                workstation_export,
                "workstation-root",
                Vec::new(),
            )
            .unwrap();

        let root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(ns)));

        // Layer 1 omitted from readdir & denied on walk.
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["mnt".into(), "workstation".into()],
        })
        .await
        .unwrap();
        root.call(Request::Open {
            fid: Fid::new(1),
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
        let Response::Read { data } = root
            .call(Request::Read {
                fid: Fid::new(1),
                offset: 0,
                count: 4096,
            })
            .await
            .unwrap()
        else {
            panic!("expected readdir");
        };
        let root_listing = String::from_utf8(data).unwrap();
        assert!(root_listing.lines().any(|n| n == "repo"));
        assert!(root_listing.lines().any(|n| n == ".cargo"));
        assert!(!root_listing.lines().any(|n| n == "Library"));
        assert!(!root_listing.lines().any(|n| n == ".ssh"));
        root.call(Request::Clunk { fid: Fid::new(1) })
            .await
            .unwrap();

        for rel in [
            vec!["Library"],
            vec!["Library", "Keychains"],
            vec![".ssh", "id_ed25519"],
            vec![".cargo", "credentials.toml"],
        ] {
            assert_eq!(
                direct_tree
                    .call(Request::Walk {
                        fid: Fid::ROOT,
                        newfid: Fid::new(2),
                        names: rel.iter().map(|s| (*s).to_string()).collect(),
                    })
                    .await,
                Err(ErrorCode::NoAccess),
                "HostDirFs walk on {rel:?} must fail with NoAccess"
            );
            let mut full = vec!["mnt".to_string(), "workstation".to_string()];
            full.extend(rel.iter().map(|s| (*s).to_string()));
            assert!(
                root.call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(2),
                    names: full,
                })
                .await
                .is_err(),
                "MountFs walk on {rel:?} must fail closed"
            );
        }

        // Layer 2 `.env` is visible in readdir, fails open as SecretRedacted, and can be approved once.
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(3),
            names: vec!["mnt".into(), "workstation".into(), "repo".into()],
        })
        .await
        .unwrap();
        root.call(Request::Open {
            fid: Fid::new(3),
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
        let Response::Read { data } = root
            .call(Request::Read {
                fid: Fid::new(3),
                offset: 0,
                count: 4096,
            })
            .await
            .unwrap()
        else {
            panic!("expected repo readdir");
        };
        let repo_listing = String::from_utf8(data).unwrap();
        assert!(repo_listing.lines().any(|n| n == ".env"));
        assert!(repo_listing.lines().any(|n| n == ".env.example"));
        assert!(repo_listing.lines().any(|n| n == "private.key"));
        root.call(Request::Clunk { fid: Fid::new(3) })
            .await
            .unwrap();

        // Request single-file Layer 2 override via `/mnt/host-mount/requests/clone`.
        let hm = InProcessTransport::new(service.file_server_for_process(7));
        hm.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(4),
            names: vec!["requests".into(), "clone".into()],
        })
        .await
        .unwrap();
        hm.call(Request::Open {
            fid: Fid::new(4),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
        let Response::Read { data } = hm
            .call(Request::Read {
                fid: Fid::new(4),
                offset: 0,
                count: 128,
            })
            .await
            .unwrap()
        else {
            panic!("expected clone id");
        };
        let req_id = String::from_utf8(data).unwrap();
        let doc = serde_json::to_vec(&serde_json::json!({
            "namespace_path": "/mnt/workstation/repo/.env",
            "access": "read_only",
            "reason": "Inspect DB_PASSWORD setting once",
        }))
        .unwrap();
        hm.call(Request::Write {
            fid: Fid::new(4),
            offset: 0,
            data: doc,
        })
        .await
        .unwrap();
        hm.call(Request::Clunk { fid: Fid::new(4) }).await.unwrap();

        // Approving via regular `approve_host_mount` fails closed (never creates a directory grant).
        assert!(
            approve_host_mount(&service, &req_id, &home.join("repo"), "wrong-path", "user")
                .is_err()
        );
        // Request is still pending until approved through the single-use override path.
        assert!(service.pending_secret_read_override(&req_id).is_some());

        approve_secret_read_override(&service, &req_id, "local-user").unwrap();

        // One bounded read of `/mnt/workstation/repo/.env` succeeds.
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(5),
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "repo".into(),
                ".env".into(),
            ],
        })
        .await
        .unwrap();
        root.call(Request::Open {
            fid: Fid::new(5),
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
        let Response::Read { data } = root
            .call(Request::Read {
                fid: Fid::new(5),
                offset: 0,
                count: 256,
            })
            .await
            .unwrap()
        else {
            panic!("expected read bytes");
        };
        assert_eq!(data, b"DB_PASSWORD=topsecret\n");
        root.call(Request::Clunk { fid: Fid::new(5) })
            .await
            .unwrap();

        // Second read fails closed as SecretRedacted; sibling `private.key` also stays redacted.
        for (fid_num, name) in [(6, ".env"), (7, "private.key")] {
            let fid = Fid::new(fid_num);
            root.call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: vec![
                    "mnt".into(),
                    "workstation".into(),
                    "repo".into(),
                    name.into(),
                ],
            })
            .await
            .unwrap();
            assert_eq!(
                root.call(Request::Open {
                    fid,
                    mode: OpenMode::Read,
                })
                .await,
                Err(ErrorCode::SecretRedacted),
                "{name} must fail as SecretRedacted"
            );
            root.call(Request::Clunk { fid }).await.unwrap();
        }

        // Sandbox projection also hides Layer 1 entries and blocks Layer 2 reads.
        let binding = ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/workstation/repo"),
            PathBuf::from("/tmp/alan-secret-guard-test-scratch"),
        );
        let adapter = service.reconcile(7, binding).unwrap().adapter().unwrap();
        let sandbox = adapter.sandbox().unwrap();
        assert!(
            sandbox
                .read(&home.join("repo/.env"))
                .await
                .unwrap_err()
                .to_string()
                .contains("secret-redacted")
        );
        assert_eq!(
            sandbox
                .read_string(&home.join("repo/.env.example"))
                .await
                .unwrap(),
            "DB_PASSWORD=placeholder\n"
        );
    }
}
