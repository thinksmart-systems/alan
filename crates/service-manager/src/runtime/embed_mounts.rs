//! Caller `/mnt/<name>` validation and capability-preserving projection onto Boot Units.

use alan_kernel::{Access, Namespace};
use anyhow::{Result, ensure};

use crate::BootUnit;

/// Mount segments under `/mnt/` owned by Alan OS system services (non-package
/// built-in mounts) and reserved against package ID collisions and caller mount
/// propagation overrides. Note: `"desktop"` is a first-party fileserver package
/// ID, so it is excluded here while remaining reserved in
/// [`RESERVED_MOUNT_NAMESPACE_ROOTS`].
pub(crate) const RESERVED_MNT_ROOTS: &[&str] = &[
    "catalog",
    "connections",
    "host-mount",
    "llm",
    "mem",
    "metrics",
    "package",
    "route",
    "service-manager",
    "term",
    "work",
];

/// Canonical reserved `/mnt/<root>` namespace segments across Host Mount
/// requests, `request_mount`, and caller embed mount validation.
pub(crate) const RESERVED_MOUNT_NAMESPACE_ROOTS: &[&str] = &[
    "catalog",
    "connections",
    "desktop",
    "host-mount",
    "llm",
    "mem",
    "metrics",
    "package",
    "route",
    "service-manager",
    "term",
    "work",
];

fn reserved_root_in(path: &str, roots: &[&'static str]) -> Option<&'static str> {
    if path == "/mnt" {
        return Some("");
    }
    let suffix = path.strip_prefix("/mnt/")?;
    let segment = suffix.split('/').next()?;
    roots.iter().copied().find(|reserved| *reserved == segment)
}

/// Extract caller mounts and reject `/mnt` itself and all subtrees named
/// in [`RESERVED_MOUNT_NAMESPACE_ROOTS`].
pub(crate) fn caller_mnt_mounts(namespace: &Namespace) -> Result<Vec<(String, Access)>> {
    let mut mounts = Vec::new();
    for (path, access) in namespace.describe() {
        if path == "/mnt" {
            anyhow::bail!("caller cannot supply `/mnt` directly; use `/mnt/<name>`");
        }
        if let Some(reserved) = reserved_root_in(&path, RESERVED_MOUNT_NAMESPACE_ROOTS) {
            anyhow::bail!("caller cannot supply reserved `/mnt/{reserved}` mount `{path}`");
        }
        if path.starts_with("/mnt/") {
            mounts.push((path, access));
        }
    }
    Ok(mounts)
}

/// Extract non-reserved `/mnt/<name>` mounts from a namespace without failing on
/// Alan OS internal service mounts already installed in `system_namespace`.
pub(crate) fn non_reserved_mnt_mounts(namespace: &Namespace) -> Vec<(String, Access)> {
    let mut mounts = Vec::new();
    for (path, access) in namespace.describe() {
        if path.starts_with("/mnt/") && reserved_root_in(&path, RESERVED_MNT_ROOTS).is_none() {
            mounts.push((path, access));
        }
    }
    mounts
}

/// Project `unit` mounts from `base`, re-projecting caller non-reserved
/// `/mnt/<name>` mounts after `/mnt` (`ReadOnly`) so caller-requested `ReadWrite`
/// access is preserved without violating monotonic `project_mounts`.
pub(crate) fn project_boot_unit_with_caller_mnt(
    base: &Namespace,
    unit: &BootUnit,
) -> Result<Namespace> {
    let caller_mnt = non_reserved_mnt_mounts(base);
    let extra_mnt: Vec<(&str, &str, Access)> = caller_mnt
        .iter()
        .filter(|(path, _)| !unit.mounts.iter().any(|mount| mount.path == *path))
        .map(|(path, access)| (path.as_str(), path.as_str(), *access))
        .collect();
    let declarations = unit
        .mounts
        .iter()
        .map(|mount| {
            (
                mount.path.as_str(),
                mount.source.as_str(),
                match mount.access {
                    crate::MountAccess::Read => Access::ReadOnly,
                    crate::MountAccess::Write => Access::ReadWrite,
                },
            )
        })
        .chain(extra_mnt);
    let namespace = base.project_mounts(declarations).map_err(|_| {
        anyhow::anyhow!(
            "Boot Unit `{}` requests an unavailable mount projection",
            unit.name
        )
    })?;
    for descriptor in &unit.descriptors {
        ensure!(
            namespace.resolve(&descriptor.path).is_ok(),
            "Boot Unit `{}` descriptor {} is outside its namespace",
            unit.name,
            descriptor.number
        );
    }
    Ok(namespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::InProcessTransport;
    use std::sync::Arc;

    #[test]
    fn caller_mnt_mounts_rejects_reserved_roots() {
        for reserved in [
            "/mnt",
            "/mnt/catalog",
            "/mnt/catalog/repos",
            "/mnt/connections",
            "/mnt/desktop",
            "/mnt/desktop/windows",
            "/mnt/host-mount",
            "/mnt/llm",
            "/mnt/mem",
            "/mnt/metrics",
            "/mnt/metrics/events",
            "/mnt/package",
            "/mnt/route",
            "/mnt/service-manager",
            "/mnt/term",
            "/mnt/term/input",
            "/mnt/work",
            "/mnt/work/catalog",
            "/mnt/llm/nested",
        ] {
            let mut ns = Namespace::new();
            ns.mount(
                reserved,
                InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::writable())),
                Access::ReadWrite,
            );
            assert!(
                caller_mnt_mounts(&ns).is_err(),
                "expected `{reserved}` to be rejected"
            );
        }
        assert_eq!(
            RESERVED_MOUNT_NAMESPACE_ROOTS,
            &[
                "catalog",
                "connections",
                "desktop",
                "host-mount",
                "llm",
                "mem",
                "metrics",
                "package",
                "route",
                "service-manager",
                "term",
                "work",
            ]
        );
        // First-party `/mnt/desktop` package mount stays visible to `non_reserved_mnt_mounts`.
        let mut system_ns = Namespace::new();
        system_ns.mount(
            "/mnt/desktop",
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::writable())),
            Access::ReadWrite,
        );
        assert_eq!(
            non_reserved_mnt_mounts(&system_ns),
            vec![("/mnt/desktop".to_string(), Access::ReadWrite)]
        );
    }

    #[test]
    fn project_boot_unit_preserves_caller_read_write_without_clamping() {
        let mut base = Namespace::new();
        base.mount(
            "/mnt",
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
        base.mount(
            "/mnt/my-app",
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::writable())),
            Access::ReadWrite,
        );
        base.mount(
            "/mnt/ro-app",
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
        let unit = BootUnit::parse(
            r#"
name = "root-agent"
executable = "/bin/alan-agent"
after = []
required = true
timeout_ms = 1000
restart = "on-failure"
restart_limit = 3
initial_backoff_ms = 10
max_backoff_ms = 100
stable_reset_ms = 1000
published_handles = []
[[mounts]]
path = "/mnt"
source = "/mnt"
access = "read"
"#,
        )
        .unwrap();
        let projected = project_boot_unit_with_caller_mnt(&base, &unit).unwrap();
        assert_eq!(projected.union_at("/mnt/my-app").len(), 1);
        assert_eq!(projected.union_at("/mnt/ro-app").len(), 1);
        assert_eq!(projected.resolve("/mnt").unwrap().access, Access::ReadOnly);
        assert_eq!(
            projected.resolve("/mnt/my-app").unwrap().access,
            Access::ReadWrite
        );
        assert_eq!(
            projected.resolve("/mnt/ro-app").unwrap().access,
            Access::ReadOnly
        );
    }
}
