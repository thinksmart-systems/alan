//! Unified `Workstation Host` `aP` attachment surface backed by a real [`AlanOsHost`].
//!
//! Boots an `AlanOsHost` on the Workstation's `HostEndpointPaths`, exposing the real
//! Root Agent Process (`/proc/root_agent`, `/agent/root`, `/mnt/branch`, `HostCommandPlane`),
//! `/srv/workstation`, the quiescable persistent `/mnt/personal` private disk tree, the
//! optional read-only Two-Layer Secret Guard `/mnt/workstation` host projection, a
//! Workstation Host Mount adapter enabling shared `! cd /mnt/personal/...` directory changes,
//! and a VM-backed `bash` Tool implementation (`WorkstationVmBashTool`) that routes all Root
//! and child Agent command execution directly through the persistent Local VM substrate.
//!
//! Because this uses [`AlanOsHost`] directly, `LocalAttachment`, `alan attach --workstation`,
//! `alan ns`, `alan host mount promote`, and `Alan.app` share the exact same `aP` contract.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::tools::{Tool, ToolContext, ToolResult};
use alan_agent_protocol::{ExecutionIsolation, ToolCapability};
use alan_ap::reference::MemFs;
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::Access;
use alan_service_manager::HostMountAccess;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::sync::{RwLock, RwLockWriteGuard, oneshot};
use tokio::task::JoinHandle;

use crate::boot::HostBootConfig;
use crate::local::{AlanOsHost, HostEndpointPaths, HostOwnerKind, HostStatus};
use crate::paths::SystemStorePaths;

use super::host_projection::GuardedHostProjection;
use super::mount_adapter::{
    QuiescablePersonalFs, WorkstationHostMountExportAdapter, WorkstationMountExport,
};
use super::substrate::{VmInstanceHandle, VmSubstrate};

const VM_BASH_DEFAULT_TIMEOUT_SECS: u64 = 180;
const VM_BASH_MAX_TIMEOUT_SECS: u64 = 600;
const WORKSTATION_PERSONAL_GRANT_ID: &str = "workstation-personal";
const WORKSTATION_PROJECTION_GRANT_ID: &str = "workstation-host-projection";

/// VM-backed `bash` Tool installed on a Local Persistent VM Workstation's [`AlanOsHost`].
///
/// Replaces the host-native `BashTool` (both in the Root registry and in its child-Process
/// factory) so attached Agent turns execute commands inside the running persistent VM while
/// enforcing the calling Process's live `HostMountService` / `Sandbox` authority (denying any
/// Process that lacks full mount authority for the volumes exposed inside the shared VM) and
/// holding a shared `quiesce_gate` read lock that drains cleanly during online snapshots.
#[derive(Clone)]
pub(crate) struct WorkstationVmBashTool {
    substrate: Arc<dyn VmSubstrate>,
    handle: VmInstanceHandle,
    quiesce_gate: Arc<RwLock<()>>,
    personal_host_root: PathBuf,
    projection_mount_point: Option<String>,
    projection_host_root: Option<PathBuf>,
    projection_read_denylist: Vec<PathBuf>,
}

impl WorkstationVmBashTool {
    fn new(
        substrate: Arc<dyn VmSubstrate>,
        handle: VmInstanceHandle,
        quiesce_gate: Arc<RwLock<()>>,
        personal_host_root: PathBuf,
        projection_mount_point: Option<String>,
        projection_host_root: Option<PathBuf>,
        projection_read_denylist: Vec<PathBuf>,
    ) -> Self {
        Self {
            substrate,
            handle,
            quiesce_gate,
            personal_host_root,
            projection_mount_point,
            projection_host_root,
            projection_read_denylist,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(substrate: Arc<dyn VmSubstrate>, handle: VmInstanceHandle) -> Self {
        Self::new(
            substrate,
            handle,
            Arc::new(RwLock::new(())),
            PathBuf::from("/personal"),
            None,
            None,
            Vec::new(),
        )
    }

    #[cfg(test)]
    pub(crate) fn new_for_authority_test(
        substrate: Arc<dyn VmSubstrate>,
        handle: VmInstanceHandle,
        personal_host_root: PathBuf,
        projection_mount_point: Option<String>,
        projection_host_root: Option<PathBuf>,
        projection_read_denylist: Vec<PathBuf>,
    ) -> Self {
        Self::new(
            substrate,
            handle,
            Arc::new(RwLock::new(())),
            personal_host_root,
            projection_mount_point,
            projection_host_root,
            projection_read_denylist,
        )
    }

    fn authorize_vm_execution(&self, ctx: &ToolContext, guest_cwd: &str) -> Result<()> {
        let adapter = ctx.execution_adapter().context(
            "Local VM Workstation bash execution denied: calling Process holds no active mount authority",
        )?;
        let sandbox = adapter.sandbox().context(
            "Local VM Workstation bash execution denied: calling Process has no active sandbox",
        )?;
        let spec = sandbox.spec();

        ensure!(
            spec.writable_roots
                .iter()
                .any(|root| self.personal_host_root.starts_with(root)),
            "Local VM Workstation bash execution denied: Process lacks ReadWrite mount authority for `/mnt/personal`"
        );
        ensure!(
            !spec
                .read_denylist
                .iter()
                .any(|denied| denied.starts_with(&self.personal_host_root)),
            "Local VM Workstation bash execution denied: Process sandbox restricts paths inside `/mnt/personal` exposed directly by the shared VM"
        );

        if let Some(proj_root) = &self.projection_host_root {
            let proj_mount = self
                .projection_mount_point
                .as_deref()
                .unwrap_or("/mnt/workstation");
            ensure!(
                spec.readable_roots
                    .iter()
                    .any(|root| proj_root.starts_with(root)),
                "Local VM Workstation bash execution denied: Process lacks read mount authority for `{proj_mount}` mounted inside the shared VM"
            );
            ensure!(
                spec.read_denylist
                    .iter()
                    .filter(|denied| denied.starts_with(proj_root))
                    .all(|denied| {
                        self.projection_read_denylist
                            .iter()
                            .any(|enforced| denied.starts_with(enforced))
                    }),
                "Local VM Workstation bash execution denied: Process sandbox restricts paths under `{proj_mount}` not enforced by the VM projection"
            );
        }

        let ns_cwd = if guest_cwd == "/personal" {
            "/mnt/personal".to_string()
        } else if let Some(rest) = guest_cwd.strip_prefix("/personal/") {
            format!("/mnt/personal/{rest}")
        } else {
            guest_cwd.to_string()
        };
        adapter
            .resolve_path(Path::new("/"), Path::new(&ns_cwd))
            .with_context(|| {
                format!(
                    "Local VM Workstation bash execution denied: target directory `{guest_cwd}` is outside Process mount authority"
                )
            })?;
        Ok(())
    }

    pub(crate) fn resolve_guest_cwd(
        &self,
        ctx_cwd: &Path,
        explicit_cwd: Option<&str>,
    ) -> Result<String> {
        let proj_hint = self
            .projection_mount_point
            .as_deref()
            .map(|m| format!(", `{m}`"))
            .unwrap_or_default();

        if let Some(raw) = explicit_cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let candidate = Path::new(raw);
            let combined = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                let base = self.resolve_shared_cwd_base(ctx_cwd, &proj_hint)?;
                Path::new(&base).join(candidate)
            };
            let normalized = normalize_no_escape(&combined)?;
            return self.map_namespace_dir_to_guest(&normalized).with_context(|| {
                format!(
                    "bash `cwd` `{raw}` is outside the Local VM Workstation mounts (`/personal`, `/mnt/personal`{proj_hint})"
                )
            });
        }

        self.resolve_shared_cwd_base(ctx_cwd, &proj_hint)
    }

    fn resolve_shared_cwd_base(&self, ctx_cwd: &Path, proj_hint: &str) -> Result<String> {
        // Reserve the default `/personal` fallback strictly for the initial namespace root (`/`).
        // Any other selected shared cwd (such as a Host-only delegated project mount) must fail
        // closed rather than silently executing commands against unrelated `/personal` files.
        if ctx_cwd.as_os_str().is_empty() || ctx_cwd == Path::new("/") {
            return Ok("/personal".to_string());
        }
        self.map_namespace_dir_to_guest(ctx_cwd).with_context(|| {
            format!(
                "shared process cwd `{}` is not mounted inside the Local VM Workstation; run `! cd /mnt/personal` or pass an explicit `cwd` under `/mnt/personal`{proj_hint}",
                ctx_cwd.display()
            )
        })
    }

    fn map_namespace_dir_to_guest(&self, path: &Path) -> Option<String> {
        let norm = normalize_no_escape(path).ok()?;
        let norm_str = norm.to_str()?;
        if norm_str == "/personal" || norm_str.starts_with("/personal/") {
            return Some(norm_str.to_string());
        }
        if let Some(rest) = norm_str.strip_prefix("/mnt/personal") {
            if rest.is_empty() {
                return Some("/personal".to_string());
            }
            if rest.starts_with('/') {
                return Some(format!("/personal{rest}"));
            }
        }
        if let Some(proj) = self.projection_mount_point.as_deref()
            && (norm_str == proj
                || norm_str
                    .strip_prefix(proj)
                    .is_some_and(|rest| rest.starts_with('/')))
        {
            return Some(norm_str.to_string());
        }
        None
    }
}

fn normalize_no_escape(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                bail!("path `{}` must not contain `..` traversal", path.display())
            }
            Component::Prefix(_) => {
                bail!("unsupported path prefix in `{}`", path.display())
            }
        }
    }
    ensure!(
        out.is_absolute(),
        "path `{}` must resolve to an absolute VM path",
        path.display()
    );
    Ok(out)
}

fn parse_timeout_secs(value: &Value) -> u64 {
    let requested = value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|secs| secs.is_finite() && *secs >= 1.0)
            .map(|secs| secs.trunc() as u64)
    });
    requested
        .unwrap_or(VM_BASH_DEFAULT_TIMEOUT_SECS)
        .clamp(1, VM_BASH_MAX_TIMEOUT_SECS)
}

impl Tool for WorkstationVmBashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Execute a shell command inside the running Local Persistent VM Workstation (default working directory `/personal`, with optional read-only Host projection mounted under `/mnt/workstation`). Installed guest packages and `/personal` state persist across reboots and snapshots."
    }

    fn parameters_schema(&self) -> Value {
        alan_tools::BashTool::new().parameters_schema()
    }

    fn capability(&self, args: &Value) -> ToolCapability {
        alan_tools::BashTool::new().capability(args)
    }

    fn capability_is_argument_dependent(&self) -> bool {
        alan_tools::BashTool::new().capability_is_argument_dependent()
    }

    fn presentation_is_read_only(&self) -> bool {
        alan_tools::BashTool::new().presentation_is_read_only()
    }

    fn timeout_secs(&self) -> usize {
        alan_tools::BashTool::new().timeout_secs()
    }

    fn execute(&self, args: Value, ctx: &ToolContext) -> ToolResult {
        if let Some(raw_cwd) = args.get("cwd")
            && !raw_cwd.is_null()
            && !raw_cwd.is_string()
        {
            return Box::pin(async { Err(anyhow::anyhow!("bash `cwd` must be a string")) });
        }
        let requested_isolation = match args.get("isolation") {
            None | Some(Value::Null) => None,
            Some(raw) => match serde_json::from_value::<ExecutionIsolation>(raw.clone()) {
                Ok(value) => Some(value),
                Err(_) => {
                    return Box::pin(async {
                        Err(anyhow::anyhow!("unsupported execution isolation"))
                    });
                }
            },
        };
        let effective_isolation = ctx.isolation.max(requested_isolation);
        // Preserve explicit disposable `isolation: oci|microvm` + `inputs` behavior via BashTool,
        // while ensuring `isolation: sandbox` (or unset) ALWAYS executes inside this persistent VM
        // and never falls back to host-native `BashTool`.
        if matches!(
            effective_isolation,
            Some(ExecutionIsolation::Oci | ExecutionIsolation::Microvm)
        ) {
            return alan_tools::BashTool::new().execute(args, ctx);
        }
        if args.get("inputs").is_some() {
            return Box::pin(async { Err(anyhow::anyhow!("inputs require guest execution")) });
        }
        let command = match args.get("command").and_then(Value::as_str) {
            Some(cmd) if !cmd.trim().is_empty() => cmd.to_string(),
            _ => {
                return Box::pin(async {
                    Err(anyhow::anyhow!("bash `command` must be a non-empty string"))
                });
            }
        };
        let explicit_cwd = args.get("cwd").and_then(Value::as_str);
        let guest_cwd = match self.resolve_guest_cwd(&ctx.namespace_cwd, explicit_cwd) {
            Ok(cwd) => cwd,
            Err(err) => return Box::pin(async move { Err(err) }),
        };
        if let Err(err) = self.authorize_vm_execution(ctx, &guest_cwd) {
            return Box::pin(async move { Err(err) });
        }
        let timeout_secs = parse_timeout_secs(&args["timeout"]);
        let guest_command = if guest_cwd == "/personal" {
            command
        } else {
            let quoted = guest_cwd.replace('\'', "'\\''");
            format!("cd '{quoted}' || exit $?\n{command}")
        };
        let substrate = self.substrate.clone();
        let handle = self.handle.clone();
        let quiesce_gate = self.quiesce_gate.clone();

        Box::pin(async move {
            let _quiesce_guard = quiesce_gate.read().await;
            let output = substrate
                .exec_with_timeout(
                    &handle,
                    &guest_command,
                    Some(Duration::from_secs(timeout_secs)),
                )
                .await?;
            Ok(json!({
                "stdout": output.stdout,
                "stderr": output.stderr,
                "exit_code": output.exit_code,
                "success": output.exit_code == 0,
                "execution": {
                    "placement": "local_vm",
                    "backend": handle.backend.as_str(),
                    "vm_id": handle.vm_id,
                    "cwd": guest_cwd
                }
            }))
        })
    }
}

/// Live `AlanOsHost` attachment endpoint owned by one running Local Persistent VM Workstation.
pub(crate) struct WorkstationApEndpoint {
    paths: HostEndpointPaths,
    status: HostStatus,
    #[cfg(test)]
    root_pid: alan_kernel::Pid,
    #[cfg(test)]
    host_mount: Arc<alan_service_manager::HostMountService>,
    personal_tree: Arc<HostDirFs>,
    quiesce_gate: Arc<RwLock<()>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_task: Option<JoinHandle<Result<()>>>,
}

impl WorkstationApEndpoint {
    /// Boot a real [`AlanOsHost`] at `paths` with `/srv/workstation`, quiescable `/mnt/personal`,
    /// optional guarded read-only `/mnt/workstation`, Workstation `cd` authority, and VM-backed
    /// `bash` tool execution.
    #[allow(
        clippy::too_many_arguments,
        reason = "bundles explicit workstation identity, paths, VM substrate, projection, and boot config"
    )]
    pub(crate) async fn start(
        paths: HostEndpointPaths,
        workstation_store: SystemStorePaths,
        workstation_name: &str,
        substrate: Arc<dyn VmSubstrate>,
        vm_handle: VmInstanceHandle,
        personal_dir: &Path,
        host_projection: Option<&GuardedHostProjection>,
        boot_config_override: Option<HostBootConfig>,
    ) -> Result<Self> {
        let canonical_personal = dunce::canonicalize(personal_dir).with_context(|| {
            format!(
                "canonicalize workstation personal directory {}",
                personal_dir.display()
            )
        })?;
        let personal_tree = Arc::new(
            HostDirFs::new(&canonical_personal, HostDirAccess::ReadWrite).map_err(|code| {
                anyhow::anyhow!(
                    "export workstation personal directory {}: {code:?}",
                    canonical_personal.display()
                )
            })?,
        );
        let quiesce_gate = Arc::new(RwLock::new(()));
        let quiescable_personal =
            QuiescablePersonalFs::new(personal_tree.clone(), quiesce_gate.clone());

        let workstation_meta = serde_json::to_vec_pretty(&serde_json::json!({
            "name": workstation_name,
            "placement": "local_vm",
            "backend": vm_handle.backend.as_str(),
            "vm_id": vm_handle.vm_id,
            "host_projection_enabled": host_projection.is_some(),
            "host_projection_mount": host_projection.map(GuardedHostProjection::mount_point),
        }))
        .context("serialize workstation aP metadata")?;

        let vm_bash = WorkstationVmBashTool::new(
            substrate,
            vm_handle,
            quiesce_gate.clone(),
            canonical_personal.clone(),
            host_projection.map(|p| p.mount_point().to_string()),
            host_projection.map(|p| p.host_root().to_path_buf()),
            host_projection
                .map(|p| p.read_denylist().to_vec())
                .unwrap_or_default(),
        );

        let mut config = match boot_config_override {
            Some(cfg) => cfg,
            None => HostBootConfig::product_with_app_options(false, Some(workstation_store), None)?,
        };
        config = config
            .with_owner_kind(HostOwnerKind::Headless)
            .without_workstation_read_root()
            .with_workstation_vm_overrides(vm_bash, Arc::new(WorkstationHostMountExportAdapter))
            .with_namespace_mount(
                "/srv/workstation",
                Arc::new(MemFs::with_read_only_files([
                    ("status.json".to_string(), workstation_meta),
                    ("placement".to_string(), b"local_vm\n".to_vec()),
                ])),
                Access::ReadOnly,
            )
            .with_namespace_mount(
                "/mnt/personal",
                Arc::new(quiescable_personal),
                Access::ReadWrite,
            );
        if let Some(projection) = host_projection {
            config = config.with_namespace_mount(
                projection.mount_point(),
                projection.file_server(),
                Access::ReadOnly,
            );
        }

        let host = Box::pin(AlanOsHost::boot(config, paths.clone())).await?;
        let status = host.status().clone();
        let root_pid = host.root_pid();
        let host_mount = host.host_mount_service();

        // Register `/mnt/personal` (and optional guarded host projection) with HostMountService
        // so standalone `! cd /mnt/personal/<subdir>` and shared process cwd reconciliation work
        // cleanly out of the box without requiring separate Host Mount grants.
        host_mount
            .grant_direct_with_scopes(
                root_pid,
                WORKSTATION_PERSONAL_GRANT_ID.to_string(),
                "Workstation Personal".to_string(),
                "/mnt/personal".to_string(),
                HostMountAccess::ReadWrite,
                Arc::new(WorkstationMountExport::quiescable_personal(
                    personal_tree.clone(),
                    canonical_personal,
                    quiesce_gate.clone(),
                )),
                "workstation-vm",
                Vec::new(),
            )
            .context("register workstation /mnt/personal mount with HostMountService")?;
        if let Some(projection) = host_projection {
            host_mount
                .grant_direct_with_scopes(
                    root_pid,
                    WORKSTATION_PROJECTION_GRANT_ID.to_string(),
                    "Workstation Host Projection".to_string(),
                    projection.mount_point().to_string(),
                    HostMountAccess::ReadOnly,
                    Arc::new(WorkstationMountExport::host_projection(
                        projection.host_dir_fs(),
                        projection.host_root().to_path_buf(),
                        projection.read_denylist().to_vec(),
                    )),
                    "workstation-vm",
                    Vec::new(),
                )
                .context("register workstation host projection with HostMountService")?;
        }

        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let server_task = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        Ok(Self {
            paths,
            status,
            #[cfg(test)]
            root_pid,
            #[cfg(test)]
            host_mount,
            personal_tree,
            quiesce_gate,
            shutdown_tx: Some(shutdown_tx),
            server_task: Some(server_task),
        })
    }

    pub(crate) fn paths(&self) -> &HostEndpointPaths {
        &self.paths
    }

    pub(crate) fn status(&self) -> &HostStatus {
        &self.status
    }

    #[cfg(test)]
    pub(crate) fn root_pid(&self) -> alan_kernel::Pid {
        self.root_pid
    }

    #[cfg(test)]
    pub(crate) fn host_mount_service(&self) -> Arc<alan_service_manager::HostMountService> {
        self.host_mount.clone()
    }

    /// Acquire an exclusive write lock on `/mnt/personal` and VM `bash` tool dispatch so in-flight
    /// mutations finish and new mutations block while an online snapshot clones `disk/`.
    pub(crate) async fn quiesce_personal(&self) -> RwLockWriteGuard<'_, ()> {
        self.quiesce_gate.write().await
    }

    pub(crate) async fn stop(mut self) {
        self.personal_tree.revoke();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for WorkstationApEndpoint {
    fn drop(&mut self) {
        self.personal_tree.revoke();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.server_task.take() {
            task.abort();
        }
        let _ = std::fs::remove_file(&self.paths.socket);
        let _ = std::fs::remove_file(&self.paths.status);
    }
}
