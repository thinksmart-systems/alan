//! Process package seeding and explicit Process projection across `skill`, `mcp`, `tool`,
//! `provider`, and `fileserver` packages.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::TrustPosture;
use alan_agent_engine::runtime::tool_packages::{
    PackagedTool, ToolExecutionHints, ToolPackageManifest,
};
use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount, Tool};
use alan_agent_engine::{
    ProcessPackageKind, ProcessPackageReference, ProcessPackageSkillReference,
};
use alan_ap::InProcessTransport;
use alan_kernel::{Access, LiveNamespace, Namespace, SrvFs};
use anyhow::{Context, Result, bail, ensure};

use crate::fileserver_service::{FileserverLaunchGrant, FileserverManager};
use crate::local_entry::LocalEntryService;
use crate::process_launch::ProcessLaunchContext;
use crate::runtime::packages_fileserver::{
    apply_explicit_fileserver_grant_dirs, configure_desktop_fileserver_discovery,
};
use crate::{
    PackageKind, PackageReferenceLease, PackageService, PackageSnapshot, PackageSnapshotEntry,
    RootBindingMode, RootFileserverActivation, RootPackageBinding, ToolPackageExport,
};

const GITHUB_FILESERVER_PACKAGE_ID: &str = "github-fileserver";

const GITHUB_FILESERVER_PREINSTALLED_FILES: &[(&str, &[u8], bool)] = &[
    (
        "alan-package.toml",
        include_bytes!("../../packages/github-fileserver/alan-package.toml"),
        false,
    ),
    (
        "README.md",
        include_bytes!("../../packages/github-fileserver/README.md"),
        false,
    ),
    (
        "bin/githubfs",
        include_bytes!("../../packages/github-fileserver/bin/githubfs"),
        true,
    ),
    (
        "skills/github-setup/SKILL.md",
        include_bytes!("../../packages/github-fileserver/skills/github-setup/SKILL.md"),
        false,
    ),
    (
        "skills/release-prep/SKILL.md",
        include_bytes!("../../packages/github-fileserver/skills/release-prep/SKILL.md"),
        false,
    ),
    (
        "skills/self-iterate/SKILL.md",
        include_bytes!("../../packages/github-fileserver/skills/self-iterate/SKILL.md"),
        false,
    ),
];

fn preinstalled_github_fileserver_snapshot() -> Result<PackageSnapshot> {
    let entries = GITHUB_FILESERVER_PREINSTALLED_FILES
        .iter()
        .map(|(path, bytes, executable)| PackageSnapshotEntry {
            path: (*path).to_string(),
            bytes: bytes.to_vec(),
            executable: *executable,
        })
        .collect();
    PackageSnapshot::from_entries(GITHUB_FILESERVER_PACKAGE_ID, entries)
}

pub(crate) fn seed_preinstalled_packages(package_service: &Arc<PackageService>) -> Result<()> {
    package_service.retire_preinstalled("alan-shell-control")?;
    for source in alan_agent_engine::skills::preinstalled_skill_package_sources() {
        let snapshot = PackageSnapshot::from_preinstalled(&source).with_context(|| {
            format!(
                "snapshot first-party package `{}` for Package Service",
                source.package_id
            )
        })?;
        package_service.seed_preinstalled(source.package_id, snapshot)?;
    }
    let operator_installed = package_service
        .catalog()?
        .packages
        .get(GITHUB_FILESERVER_PACKAGE_ID)
        .is_some_and(|record| record.kind != PackageKind::Preinstalled);
    if !operator_installed {
        let snapshot = preinstalled_github_fileserver_snapshot()
            .context("snapshot first-party package `github-fileserver` for Package Service")?;
        package_service.seed_preinstalled(GITHUB_FILESERVER_PACKAGE_ID, snapshot)?;
    }
    Ok(())
}

pub(crate) fn namespace_with_package_references(
    mut base: Namespace,
    launch_context: &mut ProcessLaunchContext,
) -> Result<LiveNamespace> {
    for (path, bridge) in &mut launch_context.mcp_mounts {
        ensure!(base.union_at(path).is_empty(), "MCP namespace occupied");
        bridge.mount(&mut base, path)?;
    }
    for reference in &launch_context.package_references {
        base.mount(
            &reference.namespace_path,
            reference.handle(),
            Access::ReadOnly,
        );
    }
    for (path, handle) in &launch_context.package_manual_mounts {
        base.mount(path, handle.clone(), Access::ReadOnly);
    }
    for (name, manifest_bytes) in &launch_context.packaged_tool_manifests {
        base.mount(
            &format!("/bin/{name}"),
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
        base.mount(
            &format!("/lib/exec/{name}"),
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_file(
                "manifest",
                manifest_bytes.clone(),
            ))),
            Access::ReadOnly,
        );
    }
    Ok(LiveNamespace::new(base))
}

pub(crate) fn overlaps_package_namespace(path: &str) -> bool {
    namespace_paths_overlap(path, "/lib/pkg")
}

fn namespace_paths_overlap(left: &str, right: &str) -> bool {
    left == "/"
        || right == "/"
        || left == right
        || left
            .strip_prefix(right)
            .is_some_and(|suffix| suffix.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PackageProjectionMode {
    ManualsOnly,
    Full { allow_network: bool },
}

struct AcquiredPackageProjection {
    lease: Arc<PackageReferenceLease>,
    has_mcp_services: bool,
}

/// Synchronously projects read-only manuals (`/man/<pkg>` and `/lib/pkg/<pkg>`) onto
/// `launch_context` without projecting `/bin` commands or starting services.
pub(crate) fn project_package_skills_only(
    package_service: &Arc<PackageService>,
    launch_context: &mut ProcessLaunchContext,
    package_id: &str,
) -> Result<()> {
    let mut staged = launch_context.clone();
    let acquired = project_package_sync_inner(
        package_service,
        &mut staged,
        package_id,
        PackageProjectionMode::ManualsOnly,
    )?;
    staged.retain_authority(acquired.lease);
    *launch_context = staged;
    Ok(())
}

/// Synchronously projects manuals (`/man/<pkg>`, `/lib/pkg/<pkg>`) and commands (`/bin/<cmd>`).
pub(crate) fn project_package_reference(
    package_service: &Arc<PackageService>,
    launch_context: &mut ProcessLaunchContext,
    package_id: &str,
) -> Result<()> {
    project_package_reference_with_network(package_service, launch_context, package_id, true)
}

pub(crate) fn project_package_reference_with_network(
    package_service: &Arc<PackageService>,
    launch_context: &mut ProcessLaunchContext,
    package_id: &str,
    allow_network: bool,
) -> Result<()> {
    let mut staged = launch_context.clone();
    let acquired = project_package_sync_inner(
        package_service,
        &mut staged,
        package_id,
        PackageProjectionMode::Full { allow_network },
    )?;
    if acquired.has_mcp_services {
        crate::mcpfs::binding::mount_readonly_on_context(
            package_service,
            &acquired.lease,
            &mut staged,
            allow_network,
        )?;
    }
    staged.retain_authority(acquired.lease);
    *launch_context = staged;
    Ok(())
}

/// Explicitly resolves `package_id` from `package_service` and projects its facets
/// (manuals at `/man/<pkg>` + `/lib/pkg/<pkg>`, commands at `/bin/<name>`, and any
/// `protocol = "mcp"` services strictly via read-only `mcp2fs` at `/mnt/mcp/<id>`
/// with zero startup prompt tool injection).
pub(crate) async fn project_package_reference_async(
    package_service: &Arc<PackageService>,
    launch_context: &mut ProcessLaunchContext,
    package_id: &str,
) -> Result<()> {
    project_package_reference(package_service, launch_context, package_id)
}

fn collect_skill_references(
    record: &crate::PackageRecord,
    lease: &PackageReferenceLease,
) -> Result<Vec<ProcessPackageSkillReference>> {
    record
        .facets
        .manuals
        .iter()
        .map(|export| {
            ProcessPackageSkillReference::new(
                &export.skill_id,
                &export.root,
                export.dependencies.clone(),
                lease.skill_descriptor(&export.root)?,
            )
        })
        .collect()
}

fn collect_package_script_projections(
    lease: &PackageReferenceLease,
    namespace_root: &str,
) -> Result<Vec<crate::PackageScriptProjection>> {
    let Ok(canonical_content) = lease.disk_content_root() else {
        return Ok(Vec::new());
    };
    let record = lease.record();
    let mut candidates = Vec::new();
    for export in &record.facets.manuals {
        let trimmed = export.root.trim_matches('/');
        if !trimmed.is_empty() {
            candidates.push(format!("{trimmed}/scripts"));
        }
    }
    candidates.push("scripts".to_string());
    let mut projected = Vec::new();
    let mut seen_host = BTreeSet::new();
    for relative in candidates {
        let rel_path = Path::new(&relative);
        ensure!(
            !rel_path.is_absolute()
                && rel_path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
            "invalid package scripts relative path `{relative}` in `{}`",
            record.id
        );
        let candidate = canonical_content.join(rel_path);
        if let Err(err) = std::fs::symlink_metadata(&candidate) {
            if err.kind() == std::io::ErrorKind::NotFound {
                continue;
            }
            return Err(err).with_context(|| {
                format!(
                    "inspect package scripts directory `{relative}` in `{}`",
                    record.id
                )
            });
        }
        let canonical_scripts = std::fs::canonicalize(&candidate).with_context(|| {
            format!(
                "package scripts directory `{relative}` in `{}` cannot be resolved",
                record.id
            )
        })?;
        ensure!(
            canonical_scripts.starts_with(&canonical_content),
            "package scripts directory `{relative}` in `{}` escapes immutable revision",
            record.id
        );
        ensure!(
            canonical_scripts.is_dir(),
            "package scripts path `{relative}` in `{}` is not a directory",
            record.id
        );
        validate_no_escaping_symlinks(&canonical_scripts, &canonical_content, &record.id)?;
        if seen_host.insert(canonical_scripts.clone()) {
            projected.push(crate::PackageScriptProjection::new(
                PathBuf::from(format!("{namespace_root}/{relative}")),
                canonical_scripts,
            ));
        }
    }
    Ok(projected)
}

fn validate_no_escaping_symlinks(dir: &Path, root: &Path, package_id: &str) -> Result<()> {
    let mut visited = std::collections::HashSet::new();
    let mut active = std::collections::HashSet::new();
    let mut stack = vec![(dir.to_path_buf(), false)];
    while let Some((current, exiting)) = stack.pop() {
        if exiting {
            active.remove(&current);
            visited.insert(current);
            continue;
        }
        if visited.contains(&current) {
            continue;
        }
        ensure!(
            active.insert(current.clone()),
            "cyclic symlink in package `{package_id}` scripts directory"
        );
        stack.push((current.clone(), true));
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                let target = std::fs::canonicalize(&path).with_context(|| {
                    format!(
                        "symlink in package `{package_id}` scripts directory cannot be resolved"
                    )
                })?;
                ensure!(
                    target.starts_with(root),
                    "symlink in package `{package_id}` scripts directory escapes package root"
                );
                if target.is_dir() {
                    ensure!(
                        !active.contains(&target),
                        "cyclic symlink in package `{package_id}` scripts directory"
                    );
                    if !visited.contains(&target) {
                        stack.push((target, false));
                    }
                }
            } else if meta.is_dir() {
                let canonical_child = std::fs::canonicalize(&path)?;
                if !visited.contains(&canonical_child) {
                    stack.push((canonical_child, false));
                }
            }
        }
    }
    Ok(())
}

fn project_package_sync_inner(
    package_service: &Arc<PackageService>,
    launch_context: &mut ProcessLaunchContext,
    package_id: &str,
    mode: PackageProjectionMode,
) -> Result<AcquiredPackageProjection> {
    let lease = package_service.acquire(package_id)?;
    let record = lease.record().clone();
    let namespace_root = format!("/lib/pkg/{package_id}");
    let handle = InProcessTransport::new(lease.file_server()?);
    launch_context
        .namespace
        .mount(&namespace_root, handle.clone(), Access::ReadOnly);
    if record.facets.has_manuals() {
        let man_handle = InProcessTransport::new(lease.manuals_file_server()?);
        let man_path = format!("/man/{package_id}");
        launch_context
            .namespace
            .mount(&man_path, man_handle.clone(), Access::ReadOnly);
        launch_context.add_package_manual_mount(man_path, man_handle);
    }
    let kind = match record.kind {
        crate::PackageKind::Preinstalled => ProcessPackageKind::Preinstalled,
        crate::PackageKind::Installed => ProcessPackageKind::Installed,
    };
    let skills = collect_skill_references(&record, &lease)?;
    launch_context.add_package_script_projections(collect_package_script_projections(
        &lease,
        &namespace_root,
    )?);

    if let PackageProjectionMode::Full { allow_network } = mode {
        for tool_export in &record.facets.commands {
            project_packaged_tool(launch_context, &lease, tool_export, allow_network)?;
        }
    }

    launch_context.add_package_reference(ProcessPackageReference::new(
        package_id,
        &record.revision,
        kind,
        &namespace_root,
        skills,
        handle,
    )?);
    Ok(AcquiredPackageProjection {
        has_mcp_services: record.facets.has_mcp_services(),
        lease,
    })
}

fn project_packaged_tool(
    launch_context: &mut ProcessLaunchContext,
    lease: &PackageReferenceLease,
    tool_export: &ToolPackageExport,
    binding_allow_network: bool,
) -> Result<()> {
    let executable = lease.content_file_path(&tool_export.entrypoint)?;
    let effective_network = tool_export.allow_network && binding_allow_network;
    let effective_network_domains = if effective_network {
        tool_export.network_domains.clone()
    } else {
        Vec::new()
    };
    let manifest = ToolPackageManifest {
        version: ToolPackageManifest::schema_version(),
        name: tool_export.name.clone(),
        description: tool_export.description.clone(),
        parameters: tool_export.parameters.clone(),
        capability: tool_export.capability,
        capability_is_argument_dependent: tool_export.capability_is_argument_dependent,
        timeout_secs: tool_export.timeout_secs,
        execution: ToolExecutionHints {
            arguments: tool_export.arguments.clone(),
            result: "stdout_json".to_string(),
        },
        network_domains: effective_network_domains,
        required_secrets: tool_export.required_secrets.clone(),
        required_adc: tool_export.required_adc.clone(),
    };
    let tool = Arc::new(
        PackagedTool::new(manifest.clone(), executable, effective_network)?
            .with_optional_secret_resolver(launch_context.tool_secret_resolver.clone()),
    );
    mount_projected_tool(launch_context, tool, &manifest)
}

fn mount_projected_tool<T: Tool + 'static>(
    launch_context: &mut ProcessLaunchContext,
    tool: Arc<T>,
    manifest: &ToolPackageManifest,
) -> Result<()> {
    let name = tool.name().to_string();
    let bin_path = format!("/bin/{name}");
    let exec_dir = format!("/lib/exec/{name}");
    ensure!(
        !launch_context
            .namespace
            .describe()
            .iter()
            .any(|(path, _)| path == &bin_path || path == &exec_dir),
        "projected packaged Tool `{name}` collides with an existing executable mount"
    );
    ensure!(
        !launch_context
            .packaged_tools
            .iter()
            .any(|existing| existing.name() == name),
        "projected packaged Tool `{name}` collides with another packaged Tool"
    );
    let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
    launch_context.namespace.mount(
        &bin_path,
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadOnly,
    );
    launch_context.namespace.mount(
        &exec_dir,
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_file(
            "manifest",
            manifest_bytes.clone(),
        ))),
        Access::ReadOnly,
    );
    launch_context.add_packaged_tool(tool);
    launch_context.add_packaged_tool_manifest(name, manifest_bytes);
    Ok(())
}

pub(crate) fn validate_package_reference_mounts(
    launch_context: &ProcessLaunchContext,
) -> Result<()> {
    for reference in &launch_context.package_references {
        let exact_mounts = launch_context.namespace.union_at(&reference.namespace_path);
        ensure!(
            exact_mounts.len() == 1 && exact_mounts[0].access == Access::ReadOnly,
            "package reference {} requires one exact read-only Process namespace mount",
            reference.namespace_path
        );
    }
    Ok(())
}

/// Build an explicit confined [`FileserverLaunchGrant`] with Host binary/config read-only
/// visibility, explicit user-approved `--grant-dir` mounts, and optional local Unix socket
/// access for a packaged fileserver (`github`, `gdrive`, `desktop`, `browser`, or generic).
pub fn prepare_fileserver_launch_grant(
    package_id: &str,
    service_id: &str,
    activation: &RootFileserverActivation,
    trust_posture: TrustPosture,
    alan_bin_override: Option<&Path>,
    gh_bin_override: Option<&Path>,
) -> Result<FileserverLaunchGrant> {
    let access = activation.access;
    let allow_network = activation.allow_network;
    let mut host_mounts = Vec::new();
    let mut runtime_env = BTreeMap::new();

    if let Some(alan_bin) = resolve_alan_bin_for_fileserver(alan_bin_override) {
        let canonical = canonical_or_owned(&alan_bin);
        runtime_env.insert("ALAN_BIN".to_string(), canonical.display().to_string());
        push_ro_parent_dir_mount(&mut host_mounts, "/host/alan-bin", &canonical);
    }

    if service_id == "github" {
        if let Some(gh_bin) = resolve_non_empty_path(gh_bin_override, "ALAN_GITHUBFS_GH_BIN") {
            let canonical = canonical_or_owned(&gh_bin);
            runtime_env.insert(
                "ALAN_GITHUBFS_GH_BIN".to_string(),
                canonical.display().to_string(),
            );
            push_ro_parent_dir_mount(&mut host_mounts, "/host/gh-bin", &canonical);
        }
        if allow_network {
            for var in ["GH_TOKEN", "GITHUB_TOKEN", "GH_HOST"] {
                if let Some(val) = std::env::var(var)
                    .ok()
                    .filter(|v| !v.is_empty() && !v.contains(['\0', '\n', '\r']))
                {
                    runtime_env.insert(var.to_string(), val);
                }
            }
            if let Some(gh_cfg_dir) = resolve_existing_gh_config_dir() {
                let canonical = canonical_or_owned(&gh_cfg_dir);
                runtime_env.insert("GH_CONFIG_DIR".to_string(), canonical.display().to_string());
                host_mounts.push(SandboxHostMount {
                    namespace_path: PathBuf::from("/host/gh-config"),
                    host_path: canonical,
                    access: ReifiedMountAccess::ReadOnly,
                });
            }
        }
    }

    if service_id == "gdrive" && package_id == "gdrive-fileserver" && allow_network {
        let env_override = std::env::var("ALAN_GDRIVEFS_AUTH_STORAGE").ok();
        let home = std::env::var_os("HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from);
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from);
        if let Some((auth_path, auth_dir)) = resolve_gdrive_auth_storage_paths(
            env_override.as_deref(),
            home.as_deref(),
            xdg_data_home.as_deref(),
        ) {
            runtime_env.insert(
                "ALAN_GDRIVEFS_AUTH_STORAGE".to_string(),
                auth_path.display().to_string(),
            );
            push_rw_dir_mount(&mut host_mounts, "/host/gdrive-auth", &auth_dir);
        }
    }

    let mut allow_local_unix_sockets = activation.allow_local_unix_sockets;
    if service_id == "desktop" && package_id == "desktop-fileserver" {
        for key in [
            "ALAN_DESKTOPFS_ALLOW_APPS",
            "ALAN_DESKTOPFS_ALLOW_FULL_SCREEN",
            "ALAN_DESKTOPFS_TAINTED",
        ] {
            if let Some(val) = std::env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty() && !v.contains(['\0', '\n', '\r']))
            {
                runtime_env.insert(key.to_string(), val);
            }
        }
        let env_dirs = std::env::var_os("ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS");
        configure_desktop_fileserver_discovery(
            env_dirs.as_deref(),
            crate::desktopfs::default_nsh_discovery_dirs,
            &mut host_mounts,
            &mut runtime_env,
            &mut allow_local_unix_sockets,
        );
    }

    if service_id == "browser" && package_id == "browser-fileserver" {
        crate::browserfs::cdp_ws::configure_browser_fileserver_grant(
            &mut host_mounts,
            &mut runtime_env,
        );
    }

    apply_explicit_fileserver_grant_dirs(
        &activation.grant_dirs,
        &mut host_mounts,
        &mut runtime_env,
    )?;

    let allow_host_gh_token =
        package_id == "github-fileserver" && service_id == "github" && allow_network;

    let mut grant = FileserverLaunchGrant::new(package_id)
        .with_mount_access(access.into_kernel_access())
        .with_allow_network(allow_network)
        .with_allow_local_unix_sockets(allow_local_unix_sockets)
        .with_allow_host_gh_token(allow_host_gh_token)
        .with_trust_posture(trust_posture)
        .with_host_mounts(host_mounts)
        .with_runtime_env(runtime_env);
    grant.expected_service_id = Some(service_id.to_string());
    Ok(grant)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Applies explicit durable and invocation Root bindings onto ProcessLaunchContext and boot namespaces in one pass"
)]
pub(crate) async fn apply_root_package_bindings(
    package_service: &Arc<PackageService>,
    fileserver_manager: &Arc<FileserverManager>,
    srvfs: &Arc<SrvFs>,
    system_namespace: &LiveNamespace,
    local_entry: &Arc<LocalEntryService>,
    launch_context: &mut ProcessLaunchContext,
    trust_posture: TrustPosture,
    durable_bindings: &[RootPackageBinding],
    explicit_bindings: &[RootPackageBinding],
) -> Result<()> {
    let mut merged: BTreeMap<String, (RootPackageBinding, bool)> = BTreeMap::new();
    for binding in durable_bindings {
        merged.insert(binding.package_id.clone(), (binding.clone(), false));
    }
    for binding in explicit_bindings {
        merged.insert(binding.package_id.clone(), (binding.clone(), true));
    }
    if merged.is_empty() {
        return Ok(());
    }

    let mut projected_ids: BTreeSet<String> = launch_context
        .package_references
        .iter()
        .map(|reference| reference.package_id.clone())
        .collect();

    for (package_id, (binding, strict)) in merged {
        if projected_ids.contains(&package_id) {
            if strict {
                bail!("package `{package_id}` is already projected into this Process");
            }
            continue;
        }
        let mut staged = launch_context.clone();
        let result = apply_single_root_binding(
            package_service,
            fileserver_manager,
            srvfs,
            system_namespace,
            local_entry,
            &mut staged,
            trust_posture,
            &binding,
        )
        .await;
        match result {
            Ok(()) => {
                *launch_context = staged;
                projected_ids.insert(package_id);
            }
            Err(error) if strict => return Err(error),
            Err(error) => {
                tracing::warn!(
                    package_id = %binding.package_id,
                    error = %error,
                    "skipping unavailable durable Root package binding"
                );
            }
        }
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "Resolves one binding mode and mounts active fileservers into system, Root, and local-entry namespaces"
)]
async fn apply_single_root_binding(
    package_service: &Arc<PackageService>,
    fileserver_manager: &Arc<FileserverManager>,
    srvfs: &Arc<SrvFs>,
    system_namespace: &LiveNamespace,
    local_entry: &Arc<LocalEntryService>,
    launch_context: &mut ProcessLaunchContext,
    trust_posture: TrustPosture,
    binding: &RootPackageBinding,
) -> Result<()> {
    let record = package_service.resolve(&binding.package_id)?;
    match binding.mode {
        RootBindingMode::Catalog => Ok(()),
        RootBindingMode::Manuals => {
            if record.facets.has_manuals() {
                project_package_skills_only(package_service, launch_context, &binding.package_id)?;
            }
            Ok(())
        }
        RootBindingMode::Active => {
            let mut started_services = Vec::new();
            let activation_res: Result<()> = async {
                // 1. Project manuals (`/man/<pkg>`, `/lib/pkg/<pkg>`) and `/bin/<cmd>` commands.
                if record.facets.has_commands() {
                    let mut staged = launch_context.clone();
                    let acquired = project_package_sync_inner(
                        package_service,
                        &mut staged,
                        &binding.package_id,
                        PackageProjectionMode::Full {
                            allow_network: binding.allow_network,
                        },
                    )?;
                    staged.retain_authority(acquired.lease);
                    *launch_context = staged;
                } else if record.facets.has_manuals() {
                    project_package_skills_only(
                        package_service,
                        launch_context,
                        &binding.package_id,
                    )?;
                }

                // 2. Start & mount native `protocol = "ap"` FileServer services at `/mnt/<id>`.
                for ap_service in record.facets.ap_services() {
                    let mut activation = binding.activation_options();
                    activation.allow_network = binding.allow_network && ap_service.allow_network;
                    let grant = prepare_fileserver_launch_grant(
                        &binding.package_id,
                        &ap_service.id,
                        &activation,
                        trust_posture,
                        None,
                        None,
                    )?;
                    let status = fileserver_manager.start(grant).await?;
                    started_services.push(status.service_id.clone());
                    fileserver_manager
                        .mount_into_namespace(
                            &status.service_id,
                            &mut launch_context.namespace,
                            status.mount_access,
                        )
                        .await?;
                    let (transport, posted_access) = srvfs
                        .lookup(&status.service_id)
                        .await
                        .with_context(|| format!("/srv/{} is not published", status.service_id))?;
                    let effective = match (posted_access, status.mount_access) {
                        (Access::ReadWrite, Access::ReadWrite) => Access::ReadWrite,
                        _ => Access::ReadOnly,
                    };
                    fileserver_manager
                        .mount_into_live_namespace(
                            &status.service_id,
                            system_namespace,
                            status.mount_access,
                        )
                        .await?;
                    local_entry.mount_service(&status.mount_path, transport, effective);
                }

                // 3. Stage `protocol = "mcp"` services exclusively through `mcp2fs` at `/mnt/mcp/<id>`.
                if record.facets.has_mcp_services() {
                    crate::mcpfs::binding::stage(
                        package_service,
                        binding,
                        &system_namespace.snapshot(),
                        local_entry,
                        launch_context,
                    )?;
                }

                Ok(())
            }
            .await;

            if let Err(err) = activation_res {
                for sid in started_services {
                    let _ = fileserver_manager.stop(&sid).await;
                }
                return Err(err);
            }
            Ok(())
        }
    }
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn resolve_non_empty_path(explicit: Option<&Path>, env_name: &str) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    std::env::var_os(env_name)
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
}

fn resolve_alan_bin_for_fileserver(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = resolve_non_empty_path(explicit, "ALAN_BIN") {
        return Some(path);
    }
    let current = std::env::current_exe().ok()?;
    let file_name = current.file_name().and_then(|s| s.to_str())?;
    matches!(file_name, "alan" | "alan.exe").then_some(current)
}

fn resolve_existing_gh_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("GH_CONFIG_DIR")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        && dir.is_dir()
    {
        return Some(dir);
    }
    let home = std::env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)?;
    let default_dir = home.join(".config").join("gh");
    default_dir.is_dir().then_some(default_dir)
}

fn push_ro_parent_dir_mount(
    host_mounts: &mut Vec<SandboxHostMount>,
    namespace_path: &str,
    binary_path: &Path,
) {
    let Some(parent) = binary_path.parent() else {
        return;
    };
    push_dir_mount(
        host_mounts,
        namespace_path,
        parent,
        ReifiedMountAccess::ReadOnly,
        false,
    );
}

fn push_rw_dir_mount(host_mounts: &mut Vec<SandboxHostMount>, namespace_path: &str, dir: &Path) {
    push_dir_mount(
        host_mounts,
        namespace_path,
        dir,
        ReifiedMountAccess::ReadWrite,
        true,
    );
}

fn push_dir_mount(
    host_mounts: &mut Vec<SandboxHostMount>,
    namespace_path: &str,
    dir: &Path,
    access: ReifiedMountAccess,
    allow_uncreated_dir: bool,
) {
    let dir = canonical_or_owned(dir);
    if dir.exists() {
        if !dir.is_dir() {
            return;
        }
    } else if !allow_uncreated_dir {
        return;
    }
    if matches!(dir.to_str(), Some("/" | "/bin" | "/usr/bin")) {
        return;
    }
    if host_mounts.iter().any(|existing| existing.host_path == dir) {
        return;
    }
    host_mounts.push(SandboxHostMount {
        namespace_path: PathBuf::from(namespace_path),
        host_path: dir,
        access,
    });
}

fn resolve_gdrive_auth_storage_paths(
    env_override: Option<&str>,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Option<(PathBuf, PathBuf)> {
    let raw_path = if let Some(val) = env_override
        .map(str::trim)
        .filter(|val| !val.is_empty() && !val.contains(['\0', '\n', '\r']))
    {
        PathBuf::from(val)
    } else {
        let data_dir = if cfg!(target_os = "macos") {
            home.map(|h| h.join("Library").join("Application Support"))?
        } else {
            xdg_data_home
                .filter(|path| path.is_absolute())
                .map(Path::to_path_buf)
                .or_else(|| home.map(|h| h.join(".local").join("share")))?
        };
        data_dir
            .join("Alan")
            .join("Host Store")
            .join("gdrive")
            .join("auth.json")
    };
    let parent = raw_path.parent()?;
    let file_name = raw_path.file_name()?;
    let canonical_parent = canonical_or_owned(parent);
    Some((canonical_parent.join(file_name), canonical_parent))
}

#[cfg(test)]
#[path = "packages_tests.rs"]
mod tests;
