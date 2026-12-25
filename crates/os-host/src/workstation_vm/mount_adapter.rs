//! Workstation Host Mount export, quiescable `/mnt/personal` wrapper, and combined
//! [`ToolExecutionAdapter`] enabling shared `! cd` and read-only/read-write sandbox enforcement
//! across `/mnt/personal`, optional guarded `/mnt/workstation`, and any additional native Host
//! Mount grants.

use std::any::Any;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{
    ReifiedMountAccess, Sandbox, SandboxHostMount, SandboxSpec, ToolExecutionAdapter,
};
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_hostfs::HostDirFs;
use alan_service_manager::{
    HostMountAccess, HostMountExport, HostMountExportAdapter, HostMountToolProjection,
    PackageScriptProjection,
};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::host_mounts::{
    NativeHostMountExportAdapter, native_export_host_path, native_export_is_staged_workspace,
};

/// Wrapper around a [`FileServer`] for `/mnt/personal` that shares a read lock across active
/// `aP` operations so online VM snapshots can acquire an exclusive write lock and drain
/// in-flight `/mnt/personal` mutations before cloning `disk/`.
pub(crate) struct QuiescablePersonalFs {
    inner: Arc<dyn FileServer>,
    quiesce_gate: Arc<RwLock<()>>,
}

impl QuiescablePersonalFs {
    pub(crate) fn new(inner: Arc<dyn FileServer>, quiesce_gate: Arc<RwLock<()>>) -> Self {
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
pub(crate) struct WorkstationMountExport {
    tree: Arc<HostDirFs>,
    host_root: PathBuf,
    maximum_access: HostMountAccess,
    quiesce_gate: Option<Arc<RwLock<()>>>,
    read_denylist: Vec<PathBuf>,
}

impl std::fmt::Debug for WorkstationMountExport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkstationMountExport")
            .field("maximum_access", &self.maximum_access)
            .field("quiescable", &self.quiesce_gate.is_some())
            .finish()
    }
}

impl WorkstationMountExport {
    pub(crate) fn quiescable_personal(
        tree: Arc<HostDirFs>,
        host_root: PathBuf,
        quiesce_gate: Arc<RwLock<()>>,
    ) -> Self {
        Self {
            tree,
            host_root,
            maximum_access: HostMountAccess::ReadWrite,
            quiesce_gate: Some(quiesce_gate),
            read_denylist: Vec::new(),
        }
    }

    pub(crate) fn host_projection(
        tree: Arc<HostDirFs>,
        host_root: PathBuf,
        read_denylist: Vec<PathBuf>,
    ) -> Self {
        Self {
            tree,
            host_root,
            maximum_access: HostMountAccess::ReadOnly,
            quiesce_gate: None,
            read_denylist,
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
    access: HostMountAccess,
    tree: Arc<HostDirFs>,
}

impl std::fmt::Debug for ResolvedWorkstationMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedWorkstationMount")
            .field("namespace_path", &self.namespace_path)
            .field("access", &self.access)
            .finish()
    }
}

/// Host Mount export adapter combining Workstation VM mounts (`/mnt/personal`, optional
/// `/mnt/workstation`) with [`NativeHostMountExportAdapter`] for any delegated Host projects,
/// constructing one combined [`Sandbox`] preserving every mount's exact read-only/read-write
/// access and Layer 1 read denylist.
#[derive(Debug, Default)]
pub(crate) struct WorkstationHostMountExportAdapter;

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
        let mut combined_sandbox_mounts = Vec::new();
        let mut extra_read_denylist = Vec::new();
        let mut exempt_roots = Vec::new();

        for projection in projections {
            if let Some(ws_export) = projection
                .export()
                .as_any()
                .downcast_ref::<WorkstationMountExport>()
            {
                ensure!(
                    ws_export.maximum_access == HostMountAccess::ReadWrite
                        || projection.access == HostMountAccess::ReadOnly,
                    "workstation Host Mount authority cannot amplify read-only export access"
                );
                ensure!(
                    ws_export.tree.backing_root_is_current(),
                    "workstation mount backing unavailable at {}",
                    projection.namespace_path.display()
                );
                combined_sandbox_mounts.push(SandboxHostMount {
                    namespace_path: projection.namespace_path.clone(),
                    host_path: ws_export.host_root.clone(),
                    access: reified_access(projection.access),
                });
                // Narrowly exempt Alan's managed VM private personal storage root from
                // ancestor Layer 1 denials (`System Store`, `~/Library`) so native read-only
                // tools (`grep`/`glob`) can inspect `/mnt/personal` without weakening denials
                // on the rest of `System Store` or `~/Library`. Never exempt Host projections.
                if ws_export.quiesce_gate.is_some()
                    && !exempt_roots.iter().any(|r| r == &ws_export.host_root)
                {
                    exempt_roots.push(ws_export.host_root.clone());
                }
                for denied in &ws_export.read_denylist {
                    if !extra_read_denylist.iter().any(|e| e == denied) {
                        extra_read_denylist.push(denied.clone());
                    }
                }
                vm_mounts.push(ResolvedWorkstationMount {
                    namespace_path: projection.namespace_path.clone(),
                    host_root: ws_export.host_root.clone(),
                    access: projection.access,
                    tree: ws_export.tree.clone(),
                });
            } else {
                if let Some(host_path) = native_export_host_path(projection.export().as_ref()) {
                    if native_export_is_staged_workspace(projection.export().as_ref())
                        && !exempt_roots.iter().any(|r| r == &host_path)
                    {
                        exempt_roots.push(host_path.clone());
                    }
                    combined_sandbox_mounts.push(SandboxHostMount {
                        namespace_path: projection.namespace_path.clone(),
                        host_path,
                        access: reified_access(projection.access),
                    });
                }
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

        let mut combined_spec = SandboxSpec::from_host_mounts(&combined_sandbox_mounts);
        if let Some(native) = &native_fallback
            && let Ok(native_sandbox) = native.sandbox()
        {
            for denied in &native_sandbox.spec().read_denylist {
                if !combined_spec.read_denylist.iter().any(|e| e == denied) {
                    combined_spec.read_denylist.push(denied.clone());
                }
            }
        }
        for denied in extra_read_denylist {
            if !combined_spec.read_denylist.iter().any(|e| e == &denied) {
                combined_spec.read_denylist.push(denied);
            }
        }

        Ok(Arc::new(WorkstationToolExecutionAdapter {
            vm_mounts,
            native_fallback,
            namespace_cwd: normalized_cwd,
            sandbox: Sandbox::from_spec(combined_spec).with_staged_workspace_roots(exempt_roots),
        }))
    }
}

fn reified_access(access: HostMountAccess) -> ReifiedMountAccess {
    match access {
        HostMountAccess::ReadOnly => ReifiedMountAccess::ReadOnly,
        HostMountAccess::ReadWrite => ReifiedMountAccess::ReadWrite,
    }
}

#[derive(Debug)]
struct WorkstationToolExecutionAdapter {
    vm_mounts: Vec<ResolvedWorkstationMount>,
    native_fallback: Option<Arc<dyn ToolExecutionAdapter>>,
    namespace_cwd: PathBuf,
    sandbox: Sandbox,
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
        let canonical_rel_segments: Vec<String> = canonical_suffix
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        ensure!(
            !mount.tree.is_layer1_excluded(&canonical_rel_segments),
            "directory `{}` is excluded by Secret Guard policy",
            namespace_path.display()
        );
        Ok(mount.namespace_path.join(canonical_suffix))
    }

    fn ensure_canonical_path_not_layer1_excluded(
        mount: &ResolvedWorkstationMount,
        suffix: &Path,
        display_path: &Path,
    ) -> Result<()> {
        // Iteratively expand all symlinks (including dangling, chained, and relative targets)
        // component-by-component with a bounded hop count, failing closed on loops or metadata
        // errors, then enforce BOTH `mount.host_root` containment and Layer 1 Secret Guard policy.
        const MAX_SYMLINK_HOPS: usize = 40;
        let mut queue: std::collections::VecDeque<std::ffi::OsString> = suffix
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_os_string()),
                Component::ParentDir => Some(std::ffi::OsString::from("..")),
                Component::CurDir => None,
                Component::RootDir | Component::Prefix(_) => None,
            })
            .collect();
        let mut current = mount.host_root.clone();
        let mut hops = 0usize;

        while let Some(part) = queue.pop_front() {
            if part == "." {
                continue;
            }
            if part == ".." {
                if current != Path::new("/") {
                    current.pop();
                }
                continue;
            }
            let candidate = current.join(&part);
            match std::fs::symlink_metadata(&candidate) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    hops += 1;
                    ensure!(
                        hops <= MAX_SYMLINK_HOPS,
                        "symlink loop resolving path `{}`",
                        display_path.display()
                    );
                    let target = std::fs::read_link(&candidate).with_context(|| {
                        format!("cannot read symlink for path `{}`", display_path.display())
                    })?;
                    let mut expanded = Vec::new();
                    for comp in target.components() {
                        match comp {
                            Component::RootDir => {
                                current = PathBuf::from("/");
                            }
                            Component::CurDir => {}
                            Component::ParentDir => {
                                expanded.push(std::ffi::OsString::from(".."));
                            }
                            Component::Normal(seg) => expanded.push(seg.to_os_string()),
                            Component::Prefix(_) => {
                                bail!(
                                    "unsupported symlink target prefix in `{}`",
                                    display_path.display()
                                )
                            }
                        }
                    }
                    for seg in expanded.into_iter().rev() {
                        queue.push_front(seg);
                    }
                }
                Ok(_) => {
                    current = candidate;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    current = candidate;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "cannot inspect path `{}` for Secret Guard verification",
                            display_path.display()
                        )
                    });
                }
            }
        }

        // Canonicalize the deepest existing ancestor (e.g. normalizing macOS APFS case or `/tmp`)
        // while failing closed on any unexpected canonicalization error on an existing path.
        let mut anc = current.as_path();
        let mut missing_tail: Vec<String> = Vec::new();
        while !anc.exists() && anc.symlink_metadata().is_err() {
            if let Some(name) = anc.file_name() {
                missing_tail.push(name.to_string_lossy().into_owned());
            }
            match anc.parent() {
                Some(parent) if parent != anc => anc = parent,
                _ => break,
            }
        }
        let resolved_base = if anc.symlink_metadata().is_ok() {
            dunce::canonicalize(anc).with_context(|| {
                format!(
                    "cannot canonicalize ancestor for path `{}`",
                    display_path.display()
                )
            })?
        } else {
            anc.to_path_buf()
        };
        let mut final_path = resolved_base;
        for tail in missing_tail.into_iter().rev() {
            final_path.push(tail);
        }

        ensure!(
            final_path.starts_with(&mount.host_root),
            "path `{}` resolves outside workstation mount {}",
            display_path.display(),
            mount.namespace_path.display()
        );
        let canonical_suffix = final_path
            .strip_prefix(&mount.host_root)
            .context("checked workstation mount containment")?;
        let canonical_segments: Vec<String> = canonical_suffix
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        ensure!(
            !mount.tree.is_layer1_excluded(&canonical_segments),
            "path `{}` is excluded by Secret Guard policy",
            display_path.display()
        );
        Ok(())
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
            && let Some(primary) = self
                .vm_mounts
                .iter()
                .find(|m| m.access == HostMountAccess::ReadWrite)
                .or_else(|| self.vm_mounts.first())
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
            let rel_segments: Vec<String> = suffix
                .components()
                .filter_map(|c| match c {
                    Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            ensure!(
                !mount.tree.is_layer1_excluded(&rel_segments),
                "path `{}` is excluded by Secret Guard policy",
                normalized.display()
            );
            Self::ensure_canonical_path_not_layer1_excluded(mount, suffix, &normalized)?;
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
        Ok(self.sandbox.clone())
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
