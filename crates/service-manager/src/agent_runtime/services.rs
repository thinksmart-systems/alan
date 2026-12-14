//! Recheck the namespace delivered by `/proc/clone` before starting a child.
//! A manually constructed exec manifest must meet the same launch contract
//! as the ordinary spawn tool. Host grants are applied separately afterwards.

use alan_agent_engine::{SpawnHandle, SpawnSpec};
use alan_kernel::{Access, Namespace, Resolved};
use anyhow::{Result, ensure};

pub(super) fn validate(
    ns: &Namespace,
    spec: &SpawnSpec,
    owns: impl Fn(&str, &Resolved) -> bool,
) -> Result<()> {
    spec.validate_agent_process_launch()?;
    let policy = &spec.runtime_overrides;
    let mut remaining = policy
        .allowed_mounts
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    for (path, access) in ns.describe() {
        if path != "/mnt" && !path.starts_with("/mnt/") {
            continue;
        }
        match path.as_str() {
            "/mnt/route" if access == Access::ReadOnly => continue,
            "/mnt/host-mount" | "/mnt/llm" | "/mnt/llm/default" | "/mnt/llm/system1"
            | "/mnt/llm/system2" => continue,
            "/mnt/mem" if spec.has_handle(SpawnHandle::Memory) && access == Access::ReadOnly => {
                continue;
            }
            _ => {}
        }
        ensure!(
            remaining.remove(path.as_str()),
            "child received a service outside its allowlist"
        );
        ensure!(
            !policy.read_only || access == Access::ReadOnly,
            "read-only child received a writable service"
        );
        let mounts = ns.union_at(&path);
        ensure!(
            matches!(mounts.as_slice(), [one] if owns(&path, one)),
            "service binding unavailable for delegation"
        );
    }
    ensure!(
        remaining.is_empty(),
        "requested service mount missing from child namespace"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_protocol::{SpawnLaunchInputs, SpawnRuntimeOverrides, SpawnTarget};
    use alan_ap::{InProcessTransport, reference::MemFs};
    use std::sync::Arc;

    #[test]
    fn child_service_allowlist_requires_exact_scoped_backing() {
        let mut spec = SpawnSpec {
            target: SpawnTarget::AdHocSubagent {
                role: "research".into(),
            },
            launch: SpawnLaunchInputs::default(),
            handles: vec![],
            host_mounts: vec![],
            runtime_overrides: SpawnRuntimeOverrides::default(),
            delegated: None,
        };
        let mut child = Namespace::new();
        let issued = InProcessTransport::new(Arc::new(MemFs::writable()));
        let owns = |_: &str, mount: &Resolved| mount.is_backed_by(&issued);
        child.mount("/mnt/llm/default", issued.clone(), Access::ReadWrite);
        validate(&child, &spec, owns).unwrap();
        child.mount("/mnt/route", issued.clone(), Access::ReadWrite);
        assert!(validate(&child, &spec, owns).is_err());
        child.unmount("/mnt/route");
        child.mount("/mnt/route", issued.clone(), Access::ReadOnly);
        for path in ["/mnt/github", "/mnt/gdrive", "/mnt/mcp/payments"] {
            child.mount(path, issued.clone(), Access::ReadWrite);
            assert!(validate(&child, &spec, owns).is_err());
            spec.runtime_overrides.allowed_mounts = vec![path.into()];
            validate(&child, &spec, owns).unwrap();
            spec.runtime_overrides.read_only = true;
            assert!(validate(&child, &spec, owns).is_err());
            child.unmount(path);
            assert!(validate(&child, &spec, owns).is_err());
            child.mount(path, issued.clone(), Access::ReadOnly);
            validate(&child, &spec, owns).unwrap();
            assert!(validate(&child, &spec, |_, _| false).is_err());
            child.mount(path, issued.clone(), Access::ReadOnly);
            assert!(validate(&child, &spec, owns).is_err());
            child.unmount(path);
            spec.runtime_overrides = SpawnRuntimeOverrides::default();
        }
    }
}
