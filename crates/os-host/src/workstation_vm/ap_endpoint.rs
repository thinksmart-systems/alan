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

use std::any::Any;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::tools::{
    Sandbox, SandboxSpec, Tool, ToolContext, ToolExecutionAdapter, ToolResult,
};
use alan_agent_protocol::{ExecutionIsolation, ToolCapability};
use alan_ap::reference::MemFs;
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::Access;
use alan_service_manager::{
    HostMountAccess, HostMountExport, HostMountExportAdapter, HostMountToolProjection,
    PackageScriptProjection,
};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{RwLock, RwLockWriteGuard, oneshot};
use tokio::task::JoinHandle;

use crate::boot::HostBootConfig;
use crate::host_mounts::NativeHostMountExportAdapter;
use crate::local::{AlanOsHost, HostEndpointPaths, HostOwnerKind, HostStatus};
use crate::paths::SystemStorePaths;

use super::host_projection::GuardedHostProjection;
use super::substrate::{VmInstanceHandle, VmSubstrate};

const VM_BASH_DEFAULT_TIMEOUT_SECS: u64 = 180;
const VM_BASH_MAX_TIMEOUT_SECS: u64 = 600;
const WORKSTATION_PERSONAL_GRANT_ID: &str = "workstation-personal";
const WORKSTATION_PROJECTION_GRANT_ID: &str = "workstation-host-projection";

/// Wrapper around a [`FileServer`] for `/mnt/personal` that shares a read lock across active
/// `aP` operations so online VM snapshots can acquire an exclusive write lock and drain
/// in-flight `/mnt/personal` mutations before cloning `disk/`.
struct QuiescablePersonalFs {
    inner: Arc<dyn FileServer>,
    quiesce_gate: Arc<RwLock<()>>,
}

impl QuiescablePersonalFs {
    fn new(inner: Arc<dyn FileServer>, quiesce_gate: Arc<RwLock<()>>) -> Self {
        Self {
            inner,
            quiesce_gate,
        }
    }
}

#[async_trait]
impl FileServer for QuiescablePersonalFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.walk(fid, newfid, names).await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.open(fid, mode).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.create(fid, newfid, name, kind).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.stat(fid).await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let _guard = self.quiesce_gate.read().await;
        self.inner.clunk(fid).await
    }
}

/// Host Mount export backing a Local VM Workstation's `/mnt/personal` (quiescable RW) or
/// optional Secret-Guard `/mnt/workstation` (RO) mount so `HostMountService::reconcile` and
/// standalone `! cd` resolve directories cleanly without separate Host Mount grants.
struct WorkstationMountExport {
    tree: Arc<HostDirFs>,
    host_root: PathBuf,
    quiesce_gate: Option<Arc<RwLock<()>>>,
}

impl std::fmt::Debug for WorkstationMountExport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkstationMountExport")
            .field("quiescable", &self.quiesce_gate.is_some())
            .finish()
    }
}

impl WorkstationMountExport {
    fn quiescable_personal(
        tree: Arc<HostDirFs>,
        host_root: PathBuf,
        quiesce_gate: Arc<RwLock<()>>,
    ) -> Self {
        Self {
            tree,
            host_root,
            quiesce_gate: Some(quiesce_gate),
        }
    }

    fn host_projection(tree: Arc<HostDirFs>, host_root: PathBuf) -> Self {
        Self {
            tree,
            host_root,
            quiesce_gate: None,
        }
    }
}

impl HostMountExport for WorkstationMountExport {
    fn file_tree(&self) -> InProcessTransport {
        match &self.quiesce_gate {
            Some(gate) => InProcessTransport::new(Arc::new(QuiescablePersonalFs::new(
                self.tree.clone(),
                gate.clone(),
            ))),
            None => InProcessTransport::new(self.tree.clone()),
        }
    }

    fn file_tree_for_process(&self, pid: u64) -> InProcessTransport {
        let scoped = self.tree.scoped_for_caller(pid);
        match &self.quiesce_gate {
            Some(gate) => {
                InProcessTransport::new(Arc::new(QuiescablePersonalFs::new(scoped, gate.clone())))
            }
            None => InProcessTransport::new(scoped),
        }
    }

    fn revoke(&self) {
        self.tree.revoke();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn is_layer1_excluded(&self, relative_path: &[String]) -> bool {
        self.tree.is_layer1_excluded(relative_path)
    }

    fn is_layer2_redacted(&self, relative_path: &[String]) -> bool {
        self.tree.is_layer2_redacted(relative_path)
    }

    fn grant_single_use_secret_read(
        &self,
        pid: u64,
        relative_path: &[String],
    ) -> Result<(), ErrorCode> {
        self.tree
            .grant_single_use_secret_read_for_caller(pid, relative_path)
    }
}

#[derive(Clone)]
struct ResolvedWorkstationMount {
    namespace_path: PathBuf,
    host_root: PathBuf,
    tree: Arc<HostDirFs>,
}

impl std::fmt::Debug for ResolvedWorkstationMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedWorkstationMount")
            .field("namespace_path", &self.namespace_path)
            .finish()
    }
}

/// Host Mount export adapter combining Workstation VM mounts (`/mnt/personal`, optional
/// `/mnt/workstation`) with [`NativeHostMountExportAdapter`] for any delegated Host projects.
#[derive(Debug, Default)]
struct WorkstationHostMountExportAdapter;

impl HostMountExportAdapter for WorkstationHostMountExportAdapter {
    fn tool_execution_adapter(
        &self,
        projections: &[HostMountToolProjection],
        requested_namespace_cwd: &Path,
    ) -> Result<Arc<dyn ToolExecutionAdapter>> {
        self.tool_execution_adapter_with_package_scripts(projections, &[], requested_namespace_cwd)
    }

    fn tool_execution_adapter_with_package_scripts(
        &self,
        projections: &[HostMountToolProjection],
        package_scripts: &[PackageScriptProjection],
        requested_namespace_cwd: &Path,
    ) -> Result<Arc<dyn ToolExecutionAdapter>> {
        let mut vm_mounts = Vec::new();
        let mut native_projections = Vec::new();
        for projection in projections {
            if let Some(ws_export) = projection
                .export()
                .as_any()
                .downcast_ref::<WorkstationMountExport>()
            {
                ensure!(
                    ws_export.tree.backing_root_is_current(),
                    "workstation mount backing unavailable at {}",
                    projection.namespace_path.display()
                );
                vm_mounts.push(ResolvedWorkstationMount {
                    namespace_path: projection.namespace_path.clone(),
                    host_root: ws_export.host_root.clone(),
                    tree: ws_export.tree.clone(),
                });
            } else {
                native_projections.push(projection.clone());
            }
        }

        if vm_mounts.is_empty() {
            return NativeHostMountExportAdapter.tool_execution_adapter_with_package_scripts(
                &native_projections,
                package_scripts,
                requested_namespace_cwd,
            );
        }

        let mapped_cwd = rewrite_guest_personal_prefix(requested_namespace_cwd);
        let normalized_cwd = normalize_lexical_abs(&mapped_cwd)?;
        let matches_vm_mount = longest_vm_mount(&vm_mounts, &normalized_cwd).is_some();

        let native_fallback = if native_projections.is_empty() {
            None
        } else {
            let native_cwd = if matches_vm_mount {
                Path::new("/")
            } else {
                normalized_cwd.as_path()
            };
            Some(
                NativeHostMountExportAdapter.tool_execution_adapter_with_package_scripts(
                    &native_projections,
                    package_scripts,
                    native_cwd,
                )?,
            )
        };

        ensure!(
            normalized_cwd == Path::new("/") || matches_vm_mount || native_fallback.is_some(),
            "Tool cwd `{}` is outside live Local VM Workstation mounts",
            requested_namespace_cwd.display()
        );

        Ok(Arc::new(WorkstationToolExecutionAdapter {
            vm_mounts,
            native_fallback,
            namespace_cwd: normalized_cwd,
        }))
    }
}

#[derive(Debug)]
struct WorkstationToolExecutionAdapter {
    vm_mounts: Vec<ResolvedWorkstationMount>,
    native_fallback: Option<Arc<dyn ToolExecutionAdapter>>,
    namespace_cwd: PathBuf,
}

impl WorkstationToolExecutionAdapter {
    fn resolve_vm_directory(
        &self,
        mount: &ResolvedWorkstationMount,
        namespace_path: &Path,
    ) -> Result<PathBuf> {
        let suffix = namespace_path
            .strip_prefix(&mount.namespace_path)
            .context("selected workstation mount is a namespace prefix")?;
        let rel_segments: Vec<String> = suffix
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        ensure!(
            !mount.tree.is_layer1_excluded(&rel_segments),
            "directory `{}` is excluded by Secret Guard policy",
            namespace_path.display()
        );
        let host_path = dunce::canonicalize(mount.host_root.join(suffix))
            .with_context(|| format!("cannot resolve directory {}", namespace_path.display()))?;
        ensure!(
            host_path.is_dir(),
            "{} is not a directory",
            namespace_path.display()
        );
        ensure!(
            host_path.starts_with(&mount.host_root),
            "directory resolves outside workstation mount {}",
            mount.namespace_path.display()
        );
        let canonical_suffix = host_path
            .strip_prefix(&mount.host_root)
            .context("checked workstation mount containment")?;
        Ok(mount.namespace_path.join(canonical_suffix))
    }
}

impl ToolExecutionAdapter for WorkstationToolExecutionAdapter {
    fn namespace_cwd(&self) -> PathBuf {
        self.namespace_cwd.clone()
    }

    fn cwd(&self) -> Result<PathBuf> {
        if let Some(mount) = longest_vm_mount(&self.vm_mounts, &self.namespace_cwd) {
            let suffix = self
                .namespace_cwd
                .strip_prefix(&mount.namespace_path)
                .context("workstation mount prefix")?;
            return Ok(mount.host_root.join(suffix));
        }
        if self.namespace_cwd == Path::new("/")
            && let Some(primary) = self.vm_mounts.first()
        {
            return Ok(primary.host_root.clone());
        }
        if let Some(native) = &self.native_fallback {
            return native.cwd();
        }
        bail!(
            "Process cwd `{}` is outside Local VM Workstation mounts",
            self.namespace_cwd.display()
        )
    }

    fn resolve_path(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        let rewritten = rewrite_guest_personal_prefix(path);
        let combined = if rewritten.is_absolute() {
            rewritten
        } else {
            rewrite_guest_personal_prefix(namespace_cwd).join(rewritten)
        };
        let normalized = normalize_lexical_abs(&combined)?;
        if let Some(mount) = longest_vm_mount(&self.vm_mounts, &normalized) {
            let suffix = normalized
                .strip_prefix(&mount.namespace_path)
                .context("workstation mount prefix")?;
            return Ok(mount.host_root.join(suffix));
        }
        if let Some(native) = &self.native_fallback {
            return native.resolve_path(namespace_cwd, path);
        }
        bail!(
            "path {} is outside Local VM Workstation mounts",
            normalized.display()
        )
    }

    fn resolve_directory(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        let rewritten = rewrite_guest_personal_prefix(path);
        if rewritten.is_absolute() && normalize_lexical_abs(&rewritten)? == Path::new("/") {
            return Ok(PathBuf::from("/"));
        }
        if !rewritten.is_absolute() {
            let current = normalize_lexical_abs(&rewrite_guest_personal_prefix(namespace_cwd))?;
            if let Some(current_mount) = longest_vm_mount(&self.vm_mounts, &current) {
                let target = normalize_lexical_abs(&current.join(&rewritten))?;
                let target_mount = longest_vm_mount(&self.vm_mounts, &target)
                    .context("directory escapes Local VM Workstation mount")?;
                ensure!(
                    target_mount.namespace_path == current_mount.namespace_path,
                    "relative cd cannot switch workstation mounts; use an explicit /mnt/... path"
                );
                return self.resolve_vm_directory(target_mount, &target);
            }
            if let Some(native) = &self.native_fallback {
                return native.resolve_directory(namespace_cwd, path);
            }
            bail!("current directory is outside Local VM Workstation mounts");
        }

        let normalized = normalize_lexical_abs(&rewritten)?;
        if let Some(mount) = longest_vm_mount(&self.vm_mounts, &normalized) {
            return self.resolve_vm_directory(mount, &normalized);
        }
        if let Some(native) = &self.native_fallback {
            return native.resolve_directory(namespace_cwd, path);
        }
        bail!(
            "directory `{}` is outside Local VM Workstation mounts",
            path.display()
        )
    }

    fn visible_path(&self, host_path: &Path) -> PathBuf {
        let canon = dunce::canonicalize(host_path)
            .unwrap_or_else(|_| dunce::simplified(host_path).to_path_buf());
        if let Some(found) = self
            .vm_mounts
            .iter()
            .filter_map(|m| {
                canon.strip_prefix(&m.host_root).ok().map(|suffix| {
                    (
                        m.host_root.components().count(),
                        m.namespace_path.join(suffix),
                    )
                })
            })
            .max_by_key(|(len, _)| *len)
        {
            return found.1;
        }
        if let Some(native) = &self.native_fallback {
            return native.visible_path(host_path);
        }
        PathBuf::from("<unmapped-host-path>")
    }

    fn project_text(&self, text: &str) -> String {
        let mut projected = text.to_string();
        for mount in &self.vm_mounts {
            projected = projected.replace(
                mount.host_root.to_string_lossy().as_ref(),
                mount.namespace_path.to_string_lossy().as_ref(),
            );
        }
        if let Some(native) = &self.native_fallback {
            projected = native.project_text(&projected);
        }
        projected
    }

    fn sandbox(&self) -> Result<Sandbox> {
        if let Some(primary) = self.vm_mounts.first() {
            return Ok(Sandbox::from_spec(SandboxSpec::seed(
                primary.host_root.clone(),
            )));
        }
        if let Some(native) = &self.native_fallback {
            return native.sandbox();
        }
        bail!("no Local VM Workstation mount available for sandbox")
    }
}

fn rewrite_guest_personal_prefix(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("/personal") {
        if rest.as_os_str().is_empty() {
            return PathBuf::from("/mnt/personal");
        }
        return Path::new("/mnt/personal").join(rest);
    }
    path.to_path_buf()
}

fn normalize_lexical_abs(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if out != Path::new("/") {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(_) => bail!("unsupported path prefix in `{}`", path.display()),
        }
    }
    ensure!(
        out.is_absolute(),
        "path `{}` must resolve to an absolute namespace path",
        path.display()
    );
    Ok(out)
}

fn longest_vm_mount<'a>(
    mounts: &'a [ResolvedWorkstationMount],
    namespace_path: &Path,
) -> Option<&'a ResolvedWorkstationMount> {
    mounts
        .iter()
        .filter(|m| namespace_path.starts_with(&m.namespace_path))
        .max_by_key(|m| m.namespace_path.components().count())
}

/// VM-backed `bash` Tool installed on a Local Persistent VM Workstation's [`AlanOsHost`].
///
/// Replaces the host-native `BashTool` (both in the Root registry and in its child-Process
/// factory) so attached Agent turns execute commands inside the running persistent VM while
/// holding a shared `quiesce_gate` read lock that drains cleanly during online snapshots.
#[derive(Clone)]
pub(crate) struct WorkstationVmBashTool {
    substrate: Arc<dyn VmSubstrate>,
    handle: VmInstanceHandle,
    quiesce_gate: Arc<RwLock<()>>,
    projection_mount_point: Option<String>,
}

impl WorkstationVmBashTool {
    fn new(
        substrate: Arc<dyn VmSubstrate>,
        handle: VmInstanceHandle,
        quiesce_gate: Arc<RwLock<()>>,
        projection_mount_point: Option<String>,
    ) -> Self {
        Self {
            substrate,
            handle,
            quiesce_gate,
            projection_mount_point,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(substrate: Arc<dyn VmSubstrate>, handle: VmInstanceHandle) -> Self {
        Self::new(substrate, handle, Arc::new(RwLock::new(())), None)
    }

    fn resolve_guest_cwd(&self, ctx_cwd: &Path, explicit_cwd: Option<&str>) -> Result<String> {
        let default_base = self
            .map_namespace_dir_to_guest(ctx_cwd)
            .unwrap_or_else(|| "/personal".to_string());
        let Some(raw) = explicit_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(default_base);
        };
        let candidate = Path::new(raw);
        let combined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            Path::new(&default_base).join(candidate)
        };
        let normalized = normalize_no_escape(&combined)?;
        self.map_namespace_dir_to_guest(&normalized)
            .with_context(|| {
                format!(
                    "bash `cwd` `{raw}` is outside the Local VM Workstation mounts (`/personal`, `/mnt/personal`{})",
                    self.projection_mount_point
                        .as_deref()
                        .map(|m| format!(", `{m}`"))
                        .unwrap_or_default()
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
            host_projection.map(|p| p.mount_point().to_string()),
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

        let host = AlanOsHost::boot(config, paths.clone()).await?;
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
