//! Native Host Mount export and Tool execution projection.
//!
//! Runtime grant authority and live namespace projection belong to Host Mount
//! Service. This adapter alone retains native backing paths.

#[path = "host_mounts/jit_lease.rs"]
mod jit_lease;
#[path = "host_mounts/saved_grants.rs"]
pub mod saved_grants;
#[path = "host_mounts/secret_guard.rs"]
mod secret_guard;
#[path = "host_mounts/shell_sandbox.rs"]
mod shell_sandbox;
#[path = "host_mounts/text_projection.rs"]
mod text_projection;
#[path = "host_mounts/workstation.rs"]
pub mod workstation;

pub use secret_guard::approve_secret_read_override;
pub(crate) use secret_guard::{
    ensure_host_path_not_layer1_excluded, native_export, native_export_workspace,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{Sandbox, ToolExecutionAdapter};
use alan_ap::{ErrorCode, InProcessTransport};
use alan_hostfs::HostDirFs;
use alan_service_manager::{
    CatalogWorkstationRepoHint, HostMountAccess, HostMountExport, HostMountExportAdapter,
    HostMountGrantRecord, HostMountService, HostMountToolProjection, PackageScriptProjection,
};
use anyhow::{Context, Result};
use secret_guard::native_export_checked;
pub(crate) use secret_guard::native_export_is_staged_workspace;
use shell_sandbox::{longest_host_mount, longest_namespace_mount, normalize_tool_namespace_path};

/// Native Host adapter. This is the only component that turns a raw Host path
/// into a hostfs tree and native Tool sandbox authority.
#[derive(Debug, Default)]
pub struct NativeHostMountExportAdapter;

struct NativeHostMountExport {
    tree: Arc<HostDirFs>,
    host_path: PathBuf,
    maximum_access: HostMountAccess,
    staged_workspace: bool,
    workstation_read_root: bool,
    workstation_is_default_home: bool,
    extra_read_denylist: Vec<PathBuf>,
}

impl std::fmt::Debug for NativeHostMountExport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("NativeHostMountExport")
    }
}

impl NativeHostMountExport {
    fn root_is_current(&self) -> bool {
        canonical_host_path(&self.host_path).is_ok_and(|path| {
            path == self.host_path
                && self.tree.root() == path
                && self.tree.backing_root_is_current()
        })
    }
}

impl HostMountExport for NativeHostMountExport {
    fn file_tree(&self) -> InProcessTransport {
        InProcessTransport::new(self.tree.clone())
    }

    fn file_tree_for_process(&self, pid: u64) -> InProcessTransport {
        InProcessTransport::new(self.tree.scoped_for_caller(pid))
    }

    fn revoke(&self) {
        self.tree.revoke();
    }

    fn as_any(&self) -> &dyn std::any::Any {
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

    fn revoke_single_use_secret_read(&self, pid: u64, relative_path: &[String]) {
        self.tree
            .revoke_single_use_secret_read_for_caller(pid, relative_path);
    }

    fn discover_workstation_repositories(&self) -> Vec<CatalogWorkstationRepoHint> {
        if !self.workstation_read_root || !self.root_is_current() {
            return Vec::new();
        }
        workstation::discover_repositories_under_root(
            &self.host_path,
            self.workstation_is_default_home,
            |rel| self.tree.is_layer1_excluded(rel),
        )
    }

    fn is_default_home_workstation_root(&self) -> bool {
        self.workstation_read_root && self.workstation_is_default_home
    }

    fn derive_workstation_read_only_subtree(
        &self,
        namespace_path: &str,
        relative_path: &[String],
    ) -> std::result::Result<Arc<dyn HostMountExport>, ErrorCode> {
        jit_lease::derive_workstation_read_only_subtree(self, namespace_path, relative_path)
    }
}

#[derive(Debug, Clone)]
struct NativeToolMount {
    namespace_path: PathBuf,
    host_path: PathBuf,
    access: HostMountAccess,
    staged_workspace: bool,
    workstation_read_root: bool,
    extra_read_denylist: Vec<PathBuf>,
}

#[derive(Debug)]
struct NativeToolExecutionAdapter {
    mounts: Vec<NativeToolMount>,
    package_script_mounts: Vec<NativeToolMount>,
    projection_mounts: Vec<NativeToolMount>,
    namespace_cwd: PathBuf,
    cwd: Option<PathBuf>,
    sandbox: Sandbox,
    shell_sandbox: Sandbox,
}

impl NativeToolExecutionAdapter {
    fn resolve_namespace_directory(
        &self,
        mount: &NativeToolMount,
        namespace_path: &Path,
    ) -> Result<PathBuf> {
        let suffix = namespace_path
            .strip_prefix(&mount.namespace_path)
            .context("selected Host Mount is a namespace prefix")?;
        let host_path = dunce::canonicalize(mount.host_path.join(suffix))
            .with_context(|| format!("cannot resolve directory {}", namespace_path.display()))?;
        anyhow::ensure!(
            host_path.is_dir(),
            "{} is not a directory",
            namespace_path.display()
        );
        anyhow::ensure!(
            host_path.starts_with(&mount.host_path),
            "directory resolves outside delegated Host Mount {}",
            mount.namespace_path.display()
        );
        let suffix = host_path
            .strip_prefix(&mount.host_path)
            .context("checked Host Mount containment")?;
        Ok(mount.namespace_path.join(suffix))
    }
}

impl ToolExecutionAdapter for NativeToolExecutionAdapter {
    fn namespace_cwd(&self) -> PathBuf {
        self.namespace_cwd.clone()
    }

    fn cwd(&self) -> Result<PathBuf> {
        self.cwd.clone().with_context(|| {
            if self.mounts.is_empty() {
                "Process cwd is outside delegated Host Mounts".to_string()
            } else {
                format!(
                    "Process cwd `{}` is outside delegated Host Mounts (available mounts: {}). Pass `cwd` to `bash` or select a mounted directory.",
                    self.namespace_cwd.display(),
                    shell_sandbox::format_available_mounts(&self.mounts)
                )
            }
        })
    }

    fn resolve_path(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        let namespace_path = normalize_tool_namespace_path(if path.is_absolute() {
            path.to_path_buf()
        } else {
            namespace_cwd.join(path)
        })?;
        let mount = longest_namespace_mount(&self.mounts, &namespace_path).with_context(|| {
            format!(
                "path {} is outside delegated Host Mounts",
                namespace_path.display()
            )
        })?;
        let suffix = namespace_path
            .strip_prefix(&mount.namespace_path)
            .context("selected Host Mount is a namespace prefix")?;
        Ok(mount.host_path.join(suffix))
    }

    fn resolve_directory(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        if path.is_absolute()
            && normalize_tool_namespace_path(path.to_path_buf())? == Path::new("/")
        {
            return Ok(PathBuf::from("/"));
        }
        if !path.is_absolute() {
            let current = normalize_tool_namespace_path(namespace_cwd.to_path_buf())?;
            let current_mount = longest_namespace_mount(&self.mounts, &current)
                .context("current directory is outside delegated Host Mounts")?;
            let namespace_path = normalize_tool_namespace_path(current.join(path))?;
            let mount = longest_namespace_mount(&self.mounts, &namespace_path)
                .context("directory is outside delegated Host Mounts")?;
            anyhow::ensure!(
                mount.namespace_path == current_mount.namespace_path,
                "relative cd cannot switch Host Mounts; use an explicit /mnt/<grant> path"
            );
            return self.resolve_namespace_directory(mount, &namespace_path);
        }

        let namespace_path = normalize_tool_namespace_path(path.to_path_buf())?;
        if let Some(mount) = longest_namespace_mount(&self.mounts, &namespace_path) {
            return self.resolve_namespace_directory(mount, &namespace_path);
        }

        let host_path =
            dunce::canonicalize(path).context("cannot resolve selected Host directory")?;
        anyhow::ensure!(host_path.is_dir(), "selected Host path is not a directory");
        let mount = longest_host_mount(&self.mounts, &host_path)
            .context("directory is outside delegated Host Mounts")?;
        let suffix = host_path
            .strip_prefix(&mount.host_path)
            .context("selected Host Mount contains canonical directory")?;
        Ok(mount.namespace_path.join(suffix))
    }

    fn visible_path(&self, host_path: &Path) -> PathBuf {
        let host_path = dunce::canonicalize(host_path)
            .unwrap_or_else(|_| dunce::simplified(host_path).to_path_buf());
        self.projection_mounts
            .iter()
            .filter_map(|mount| {
                host_path.strip_prefix(&mount.host_path).ok().map(|suffix| {
                    (
                        mount.host_path.components().count(),
                        mount.namespace_path.join(suffix),
                    )
                })
            })
            .max_by_key(|(prefix_len, _)| *prefix_len)
            .map_or_else(|| PathBuf::from("<unmapped-host-path>"), |(_, path)| path)
    }

    fn project_text(&self, text: &str) -> String {
        text_projection::project_text(text, &self.projection_mounts)
    }

    fn sandbox(&self) -> Result<Sandbox> {
        Ok(self.sandbox.clone())
    }

    fn shell_sandbox(&self) -> Result<Sandbox> {
        Ok(self.shell_sandbox.clone())
    }

    fn shell_execution_at(&self, namespace_cwd: &Path, path: &Path) -> Result<(PathBuf, Sandbox)> {
        let resolved_ns = self.resolve_directory(namespace_cwd, path)?;
        shell_sandbox::resolve_shell_execution_for_directory(
            &self.mounts,
            &self.package_script_mounts,
            &resolved_ns,
        )
    }
}

impl HostMountExportAdapter for NativeHostMountExportAdapter {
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
        let mounts = projections
            .iter()
            .map(|projection| {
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
                // Sandbox construction must not move authority to a retargeted root.
                anyhow::ensure!(
                    export.root_is_current(),
                    "Host Mount backing changed or is unavailable at {}",
                    projection.namespace_path.display()
                );
                Ok(NativeToolMount {
                    namespace_path: projection.namespace_path.clone(),
                    host_path: export.host_path.clone(),
                    access: projection.access,
                    staged_workspace: export.staged_workspace,
                    workstation_read_root: export.workstation_read_root,
                    extra_read_denylist: export.extra_read_denylist.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        shell_sandbox::validate_native_tool_mounts(&mounts)?;
        let mut requested_namespace_cwd =
            normalize_tool_namespace_path(requested_namespace_cwd.to_path_buf())?;
        // Explicit cd may name native backing. Select its namespace grant before
        // the Service Manager pins the grant identity for directory validation.
        if longest_namespace_mount(&mounts, &requested_namespace_cwd).is_none()
            && let Ok(host_path) = dunce::canonicalize(&requested_namespace_cwd)
            && let Some(mount) = longest_host_mount(&mounts, &host_path)
        {
            requested_namespace_cwd = mount.namespace_path.join(
                host_path
                    .strip_prefix(&mount.host_path)
                    .context("selected Host Mount owns native cwd")?,
            );
        }
        let at_namespace_root = requested_namespace_cwd == Path::new("/");
        let selected = if at_namespace_root {
            mounts
                .iter()
                .find(|mount| mount.access == HostMountAccess::ReadWrite)
                .or_else(|| mounts.first())
        } else {
            longest_namespace_mount(&mounts, &requested_namespace_cwd)
        }
        .context("Tool cwd is outside live Host Mount authority; choose an explicit directory")?;
        let namespace_cwd = requested_namespace_cwd;
        let cwd = namespace_cwd
            .strip_prefix(&selected.namespace_path)
            .ok()
            .map(|suffix| selected.host_path.join(suffix));
        let package_script_mounts =
            shell_sandbox::validate_package_script_projections(package_scripts)?;
        let mut projection_mounts = mounts.clone();
        projection_mounts.extend(package_script_mounts.iter().cloned());
        let sandbox_spec = shell_sandbox::sandbox_spec_for_mounts(&mounts);
        let staged_workspace_roots = mounts
            .iter()
            .filter(|mount| mount.staged_workspace)
            .map(|mount| mount.host_path.clone())
            .collect::<Vec<_>>();
        let shell_sandbox =
            shell_sandbox::build_shell_sandbox_for_mount(&mounts, &package_script_mounts, selected);
        Ok(Arc::new(NativeToolExecutionAdapter {
            mounts,
            package_script_mounts,
            projection_mounts,
            namespace_cwd,
            cwd,
            sandbox: Sandbox::from_spec(sandbox_spec)
                .with_staged_workspace_roots(staged_workspace_roots),
            shell_sandbox,
        }))
    }

    fn validate_additional_projection(
        &self,
        existing: &[HostMountToolProjection],
        candidate: &HostMountToolProjection,
    ) -> Result<()> {
        jit_lease::validate_additional_projection(existing, candidate)
    }
}

/// Complete one native approval without passing its raw Host path into Alan OS.
pub fn approve_host_mount(
    service: &HostMountService,
    request_id: &str,
    host_path: &Path,
    provenance: impl Into<String>,
    actor: impl Into<String>,
) -> Result<HostMountGrantRecord> {
    anyhow::ensure!(
        service.pending_secret_read_override(request_id).is_none(),
        "single-use Layer 2 secret read override `{request_id}` must be approved via approve_secret_read_override"
    );
    let request = service
        .pending_request(request_id)
        .with_context(|| format!("unknown Host Mount request `{request_id}`"))?;
    let export = match native_export(&request.namespace_path, host_path, request.access) {
        Ok(export) => export,
        Err(error) => {
            let _ = service.fail_request(
                request_id,
                "Host adapter could not authorize or export the selected directory",
                "host-adapter",
            );
            return Err(error);
        }
    };
    service.approve_export(request_id, export, provenance, actor)
}

pub(crate) fn native_export_host_path(export: &dyn HostMountExport) -> Option<PathBuf> {
    export
        .as_any()
        .downcast_ref::<NativeHostMountExport>()
        .filter(|native| native.root_is_current())
        .map(|native| native.host_path.clone())
}

pub(super) fn canonical_host_path(path: &Path) -> Result<PathBuf> {
    Ok(std::fs::canonicalize(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
    use alan_ap::{ErrorCode, Fid, OpenMode, Request, Response};
    use alan_kernel::{Access, LiveNamespace, MountFs, Namespace, Pid};

    pub(super) fn service() -> Arc<HostMountService> {
        HostMountService::new(Arc::new(NativeHostMountExportAdapter))
    }

    async fn request(
        service: &Arc<HostMountService>,
        pid: u64,
        namespace_path: &str,
        access: HostMountAccess,
    ) -> String {
        let transport = InProcessTransport::new(service.file_server_for_process(pid));
        transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(1),
                names: vec!["requests".to_string(), "clone".to_string()],
            })
            .await
            .unwrap();
        transport
            .call(Request::Open {
                fid: Fid::new(1),
                mode: OpenMode::ReadWrite,
            })
            .await
            .unwrap();
        let Response::Read { data } = transport
            .call(Request::Read {
                fid: Fid::new(1),
                offset: 0,
                count: 128,
            })
            .await
            .unwrap()
        else {
            panic!("Host Mount clone did not return a request reference");
        };
        let request_id = String::from_utf8(data).unwrap();
        let document = serde_json::to_vec(&serde_json::json!({
            "namespace_path": namespace_path,
            "access": access,
            "reason": "native Host adapter test",
        }))
        .unwrap();
        transport
            .call(Request::Write {
                fid: Fid::new(1),
                offset: 0,
                data: document,
            })
            .await
            .unwrap();
        transport
            .call(Request::Clunk { fid: Fid::new(1) })
            .await
            .unwrap();
        request_id
    }

    pub(super) async fn approve(
        service: &Arc<HostMountService>,
        pid: u64,
        namespace_path: &str,
        access: HostMountAccess,
        host_path: &Path,
    ) -> HostMountGrantRecord {
        let request_id = request(service, pid, namespace_path, access).await;
        approve_host_mount(
            service,
            &request_id,
            host_path,
            "test-native-selection",
            "test",
        )
        .unwrap()
    }

    pub(super) fn binding(namespace_cwd: &str) -> ToolExecutionBinding {
        ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from(namespace_cwd),
            PathBuf::from("/tmp/alan-native-host-mount-test-scratch"),
        )
    }

    #[tokio::test]
    async fn native_tool_directory_changes_resolve_only_delegated_grants() {
        let project = tempfile::tempdir().unwrap();
        let source = project.path().join("src");
        std::fs::create_dir(&source).unwrap();
        let other = tempfile::tempdir().unwrap();
        let nested = other.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(source.join("file"), "data").unwrap();
        std::os::unix::fs::symlink(outside.path(), source.join("escape")).unwrap();
        let service = service();
        let namespace = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(7), namespace);
        let project_grant = approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            project.path(),
        )
        .await;
        let other_grant = approve(
            &service,
            7,
            "/mnt/other",
            HostMountAccess::ReadOnly,
            other.path(),
        )
        .await;
        let expected = service.reconcile(7, binding("/mnt/other/nested")).unwrap();
        let native = service
            .reconcile(7, binding(nested.to_str().unwrap()))
            .unwrap();
        assert_eq!(native.namespace_cwd, PathBuf::from("/mnt/other/nested"));
        assert_eq!(native.cwd_grant_id, expected.cwd_grant_id);
        let resolved = native
            .adapter()
            .unwrap()
            .resolve_directory(&native.namespace_cwd, &nested)
            .unwrap();
        assert_eq!(resolved, native.namespace_cwd);
        assert!(service.reconcile(7, native).is_ok());

        let current_binding = service.reconcile(7, binding("/mnt/project")).unwrap();
        let adapter = current_binding.adapter().unwrap();

        assert_eq!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), Path::new("src"))
                .unwrap(),
            Path::new("/mnt/project/src")
        );
        assert_eq!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), Path::new("/mnt/other/nested"))
                .unwrap(),
            Path::new("/mnt/other/nested")
        );
        assert_eq!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), other.path())
                .unwrap(),
            Path::new("/mnt/other")
        );
        assert!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), Path::new("src/escape"))
                .is_err()
        );
        assert!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), Path::new("../other"))
                .is_err()
        );
        let missing_native = PathBuf::from("/mnt").join(uuid::Uuid::new_v4().to_string());
        let error = adapter
            .resolve_directory(Path::new("/mnt/project"), &missing_native)
            .unwrap_err();
        assert_eq!(error.to_string(), "cannot resolve selected Host directory");
        assert!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), outside.path())
                .is_err()
        );
        assert!(
            adapter
                .resolve_directory(Path::new("/mnt/project"), &project.path().join("src/file"))
                .is_err()
        );

        let project_binding = service.reconcile(7, binding("/mnt/project")).unwrap();
        let root = project_binding
            .adapter()
            .unwrap()
            .resolve_directory(&project_binding.namespace_cwd, Path::new("/"))
            .unwrap();
        assert_eq!(root, Path::new("/"));
        let mut root_binding = project_binding;
        root_binding.namespace_cwd = root;
        root_binding.cwd_grant_id = None;
        root_binding = service.reconcile(7, root_binding).unwrap();
        assert_eq!(root_binding.namespace_cwd, Path::new("/"));
        assert!(root_binding.adapter().unwrap().cwd().is_err());

        service.revoke(&project_grant.id, "test").unwrap();
        service.revoke(&other_grant.id, "test").unwrap();
        let unmounted = service.reconcile(7, root_binding).unwrap();
        assert!(unmounted.adapter().is_none());
    }

    #[tokio::test]
    async fn native_approval_projects_one_handle_into_namespace_and_tool_execution() {
        let host = tempfile::tempdir().unwrap();
        std::fs::write(host.path().join("notes.txt"), "hello").unwrap();
        let service = service();
        let namespace = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(7), namespace.clone());

        let record = approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            host.path(),
        )
        .await;

        assert_eq!(record.namespace_path, "/mnt/project");
        assert!(
            !serde_json::to_string(&record)
                .unwrap()
                .contains(host.path().to_string_lossy().as_ref())
        );
        assert_eq!(
            namespace.snapshot().resolve("/mnt/project").unwrap().access,
            Access::ReadWrite
        );
        let root = InProcessTransport::new(Arc::new(MountFs::new(namespace.snapshot())));
        assert_file_bytes(&root, 10, &["mnt", "project", "notes.txt"], b"hello").await;

        let execution = service.reconcile(7, binding("/mnt/project")).unwrap();
        let adapter = execution.adapter().unwrap();
        assert_eq!(
            adapter.cwd().unwrap(),
            std::fs::canonicalize(host.path()).unwrap()
        );
        assert_eq!(
            adapter
                .resolve_path(Path::new("/mnt/project"), Path::new("notes.txt"))
                .unwrap(),
            std::fs::canonicalize(host.path())
                .unwrap()
                .join("notes.txt")
        );
        assert_eq!(
            adapter.visible_path(&host.path().join("notes.txt")),
            PathBuf::from("/mnt/project/notes.txt")
        );
        let projected = adapter.project_text(&format!(
            "failed at {}",
            std::fs::canonicalize(host.path())
                .unwrap()
                .join("notes.txt")
                .display()
        ));
        assert_eq!(projected, "failed at /mnt/project/notes.txt");
        assert!(adapter.sandbox().unwrap().is_writable(host.path()));
    }

    #[tokio::test]
    async fn read_only_handle_stays_read_only_in_namespace_and_sandbox() {
        let host = tempfile::tempdir().unwrap();
        std::fs::write(host.path().join("manual.txt"), "read me").unwrap();
        let service = service();
        let namespace = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(7), namespace.clone());

        approve(
            &service,
            7,
            "/mnt/docs",
            HostMountAccess::ReadOnly,
            host.path(),
        )
        .await;

        assert_eq!(
            namespace.snapshot().resolve("/mnt/docs").unwrap().access,
            Access::ReadOnly
        );
        let root = InProcessTransport::new(Arc::new(MountFs::new(namespace.snapshot())));
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(20),
            names: vec!["mnt".into(), "docs".into(), "manual.txt".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            root.call(Request::Open {
                fid: Fid::new(20),
                mode: OpenMode::Write,
            })
            .await,
            Err(ErrorCode::NoAccess)
        );
        let adapter = service
            .reconcile(7, binding("/mnt/docs"))
            .unwrap()
            .adapter()
            .unwrap();
        assert!(adapter.sandbox().unwrap().is_readable(host.path()));
        assert!(!adapter.sandbox().unwrap().is_writable(host.path()));
    }

    #[tokio::test]
    async fn revocation_rejects_preexisting_fids_and_discards_pending_save() {
        let host = tempfile::tempdir().unwrap();
        std::fs::write(host.path().join("notes.txt"), "original").unwrap();
        let service = service();
        let namespace = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(7), namespace.clone());
        let grant = approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            host.path(),
        )
        .await;
        let root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(namespace)));
        for (raw, mode) in [(30, OpenMode::Read), (31, OpenMode::Write)] {
            let fid = Fid::new(raw);
            root.call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: vec!["mnt".into(), "project".into(), "notes.txt".into()],
            })
            .await
            .unwrap();
            root.call(Request::Open { fid, mode }).await.unwrap();
        }
        root.call(Request::Write {
            fid: Fid::new(31),
            offset: 0,
            data: b"modified".to_vec(),
        })
        .await
        .unwrap();
        assert_eq!(
            std::fs::read(host.path().join("notes.txt")).unwrap(),
            b"original"
        );
        service.revoke(&grant.id, "test").unwrap();
        assert_eq!(
            root.call(Request::Read {
                fid: Fid::new(30),
                offset: 0,
                count: 100
            })
            .await,
            Err(ErrorCode::NoAccess)
        );
        assert_eq!(
            root.call(Request::Write {
                fid: Fid::new(31),
                offset: 0,
                data: b"forbidden".to_vec()
            })
            .await,
            Err(ErrorCode::NoAccess)
        );
        assert_eq!(
            root.call(Request::Clunk { fid: Fid::new(31) }).await,
            Err(ErrorCode::NoAccess)
        );
        assert_eq!(
            std::fs::read(host.path().join("notes.txt")).unwrap(),
            b"original"
        );
    }

    #[tokio::test]
    async fn adapter_selects_the_mount_containing_the_logical_cwd() {
        let first = tempfile::tempdir().unwrap();
        let cwd_host = tempfile::tempdir().unwrap();
        std::fs::create_dir(cwd_host.path().join("work")).unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        approve(
            &service,
            7,
            "/mnt/a",
            HostMountAccess::ReadOnly,
            first.path(),
        )
        .await;
        approve(
            &service,
            7,
            "/mnt/z",
            HostMountAccess::ReadWrite,
            cwd_host.path(),
        )
        .await;

        let execution = service.reconcile(7, binding("/mnt/z/work")).unwrap();

        assert_eq!(execution.namespace_cwd, PathBuf::from("/mnt/z/work"));
        assert_eq!(
            execution.adapter().unwrap().cwd().unwrap(),
            std::fs::canonicalize(cwd_host.path()).unwrap().join("work")
        );
    }

    #[tokio::test]
    async fn shell_authority_follows_logical_cwd_with_overlapping_native_backing() {
        let parent = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let nested = parent.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        for (namespace, root) in [
            ("/mnt/parent", parent.path()),
            ("/mnt/nested", nested.as_path()),
            ("/mnt/alias", parent.path()),
            ("/mnt/other", other.path()),
        ] {
            approve(&service, 7, namespace, HostMountAccess::ReadWrite, root).await;
        }
        for (cwd, allowed, denied) in [
            ("/mnt/parent/nested", parent.path(), other.path()),
            ("/mnt/alias/nested", parent.path(), other.path()),
            ("/mnt/nested", nested.as_path(), parent.path()),
            ("/mnt/other", other.path(), parent.path()),
        ] {
            let adapter = service
                .reconcile(7, binding(cwd))
                .unwrap()
                .adapter()
                .unwrap();
            let shell = adapter.shell_sandbox().unwrap();
            assert!(shell.is_readable(allowed));
            assert!(shell.is_writable(allowed));
            assert!(!shell.is_readable(denied));
            assert!(!shell.is_writable(denied));
            assert!(adapter.sandbox().unwrap().is_readable(denied));
            assert!(adapter.sandbox().unwrap().is_writable(denied));
        }
    }

    #[tokio::test]
    async fn mixed_access_native_overlap_is_rejected_without_amplification() {
        let host = tempfile::tempdir().unwrap();
        let nested = host.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            host.path(),
        )
        .await;
        let docs_req = request(&service, 7, "/mnt/docs", HostMountAccess::ReadOnly).await;
        let err =
            approve_host_mount(&service, &docs_req, &nested, "test-overlap", "test").unwrap_err();
        assert!(err.to_string().contains("overlap native backing"), "{err}");
        assert!(service.reconcile(7, binding("/mnt/project")).is_ok());
    }

    #[tokio::test]
    async fn namespace_path_resolution_cannot_escape_delegated_mounts() {
        let host = tempfile::tempdir().unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            host.path(),
        )
        .await;
        let adapter = service
            .reconcile(7, binding("/mnt/project"))
            .unwrap()
            .adapter()
            .unwrap();

        assert!(
            adapter
                .resolve_path(Path::new("/mnt/project"), Path::new("../../etc/passwd"))
                .is_err()
        );
        assert!(
            adapter
                .resolve_path(Path::new("/mnt/project"), Path::new("/mnt/other/file"))
                .is_err()
        );
    }

    #[tokio::test]
    async fn invalid_native_selection_fails_without_returning_a_grant() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        let request_id = request(&service, 7, "/mnt/project", HostMountAccess::ReadOnly).await;

        let error = approve_host_mount(
            &service,
            &request_id,
            file.path(),
            "test-native-selection",
            "test",
        )
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("failed to export host directory")
        );
        assert!(service.pending_request(&request_id).is_none());
    }

    async fn assert_file_bytes(root: &InProcessTransport, fid: u64, path: &[&str], want: &[u8]) {
        let fid = Fid::new(fid);
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names: path.iter().map(|name| (*name).to_string()).collect(),
        })
        .await
        .unwrap();
        root.call(Request::Open {
            fid,
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
        let Response::Read { data } = root
            .call(Request::Read {
                fid,
                offset: 0,
                count: 1024,
            })
            .await
            .unwrap()
        else {
            panic!("unexpected Host Mount read response");
        };
        assert_eq!(data, want);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "host_mounts/native_development_tests.rs"]
mod native_development_tests;

#[cfg(test)]
#[path = "host_mounts/shell_authority_tests.rs"]
mod shell_authority_tests;
