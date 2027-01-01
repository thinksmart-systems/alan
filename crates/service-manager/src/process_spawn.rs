//! Shared `/proc/clone` helpers for Service Manager and its system services.

use std::collections::BTreeMap;

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode, OwnedFid};
use alan_kernel::{Access, Credentials, LiveNamespace, Pid};
use anyhow::{Context, Result, ensure};

use crate::BootUnit;

const MAX_NAMESPACE_SPAWN_ATTEMPTS: usize = 3;

pub(crate) async fn spawn_process(
    procfs: &alan_kernel::ProcFs,
    parent: Option<Pid>,
    namespace: LiveNamespace,
    credentials: Credentials,
    executable: &str,
) -> Result<Pid> {
    spawn_process_with_descriptors(
        procfs,
        parent,
        namespace,
        credentials,
        executable,
        BTreeMap::new(),
    )
    .await
}

pub(crate) async fn spawn_unit_process(
    procfs: &alan_kernel::ProcFs,
    parent: Pid,
    system_namespace: &LiveNamespace,
    credentials: Credentials,
    unit: &BootUnit,
    extra_mounts: &[(String, Access)],
) -> Result<(Pid, LiveNamespace)> {
    let base = system_namespace.snapshot();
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
        .chain(
            extra_mounts
                .iter()
                .map(|(path, access)| (path.as_str(), path.as_str(), *access)),
        );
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
    let descriptors = unit
        .descriptors
        .iter()
        .map(|descriptor| (descriptor.number, descriptor.path.clone()))
        .collect();
    let live_namespace = LiveNamespace::new(namespace);
    let pid = spawn_process_with_descriptors(
        procfs,
        Some(parent),
        live_namespace.clone(),
        credentials,
        &unit.executable,
        descriptors,
    )
    .await?;
    Ok((pid, live_namespace))
}

/// Keep the pending Process private until the entire exec spec is accepted.
pub(crate) async fn open_clone(spawner: &alan_kernel::ProcFs) -> Result<(OwnedFid, Pid)> {
    let fid = Fid::fresh();
    let transport = InProcessTransport::new(std::sync::Arc::new(spawner.clone()));
    let owner = OwnedFid::new(&transport, fid);
    spawner
        .walk(Fid::ROOT, fid, &["clone".into()])
        .await
        .context("walk /proc/clone")?;
    spawner
        .open(fid, OpenMode::ReadWrite)
        .await
        .context("open /proc/clone")?;
    let pid = String::from_utf8(spawner.read(fid, 0, 64).await?)?
        .parse::<u64>()
        .context("invalid /proc/clone PID")?;
    Ok((owner, Pid::new(pid)))
}

async fn spawn_process_with_descriptors(
    procfs: &alan_kernel::ProcFs,
    parent: Option<Pid>,
    namespace: LiveNamespace,
    credentials: Credentials,
    executable: &str,
    descriptors: BTreeMap<u32, String>,
) -> Result<Pid> {
    let spawner = procfs.for_live_spawner(parent, namespace.clone(), credentials);
    for _ in 0..MAX_NAMESPACE_SPAWN_ATTEMPTS {
        let (namespace_snapshot, generation) = namespace.snapshot_with_generation();
        let (owner, pid) = open_clone(&spawner)
            .await
            .with_context(|| format!("allocate {executable}"))?;
        let exec = alan_kernel::ExecSpec {
            executable: executable.to_string(),
            args: Vec::new(),
            namespace: alan_kernel::ExecNamespaceManifest::from_snapshot(
                &namespace_snapshot,
                generation,
            ),
            descriptors: descriptors.clone(),
            link_parent: false,
        };
        owner
            .write_all(&serde_json::to_vec(&exec)?)
            .await
            .with_context(|| format!("write {executable} exec spec"))?;
        match owner.commit().await {
            Ok(()) => return Ok(pid),
            Err(ErrorCode::BadRequest) if namespace.generation() != generation => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("commit {executable} Process"));
            }
        }
    }
    anyhow::bail!("{executable} namespace kept changing during Process launch")
}
