//! Pure planning model for Linux reified namespace execution.
//!
//! This module translates host-backed mount authority into a stable plan that
//! can be validated on any host before a native runner consumes it.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use super::super::sandbox::NetworkPosture;

/// Default namespace path used only by the single-mount convenience builder.
pub const DEFAULT_PRIMARY_MOUNT_NAMESPACE_PATH: &str = "/mnt/source";

/// Default namespace path for the private scratch/tmp mount.
pub const DEFAULT_SCRATCH_TMP_NAMESPACE_PATH: &str = "/tmp";

pub(super) const LINUX_REIFIED_COMMAND_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Access mode for a declared host-backed mount in the reified namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReifiedMountAccess {
    ReadOnly,
    ReadWrite,
}

impl ReifiedMountAccess {
    /// Stable audit label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    /// Whether the mount permits writes.
    pub const fn is_writable(self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

/// Source behind a namespace declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReifiedMountSource {
    /// A host path that can be bind-mounted into the native subprocess view.
    Host(PathBuf),
    /// A pure Alan OS/aP file tree that is not exposed as a native filesystem path.
    Virtual,
}

/// Mount declaration supplied by sandbox authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedMountDeclaration {
    pub namespace_path: PathBuf,
    pub source: ReifiedMountSource,
    pub access: ReifiedMountAccess,
}

impl ReifiedMountDeclaration {
    /// Declare a host-backed namespace mount.
    pub fn host(
        namespace_path: impl Into<PathBuf>,
        host_path: impl Into<PathBuf>,
        access: ReifiedMountAccess,
    ) -> Self {
        Self {
            namespace_path: namespace_path.into(),
            source: ReifiedMountSource::Host(host_path.into()),
            access,
        }
    }

    /// Declare a virtual Alan OS mount that must be excluded from native reification.
    pub fn virtual_mount(namespace_path: impl Into<PathBuf>) -> Self {
        Self {
            namespace_path: namespace_path.into(),
            source: ReifiedMountSource::Virtual,
            access: ReifiedMountAccess::ReadOnly,
        }
    }
}

/// Host-backed mount included in the reified subprocess view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedHostMount {
    pub namespace_path: PathBuf,
    pub host_path: PathBuf,
    pub access: ReifiedMountAccess,
}

/// Read-only host path needed to execute common programs inside the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedExecutionSubstrateMount {
    pub namespace_path: PathBuf,
    pub host_path: PathBuf,
}

impl ReifiedExecutionSubstrateMount {
    /// Declare a read-only execution substrate mount.
    pub fn new(namespace_path: impl Into<PathBuf>, host_path: impl Into<PathBuf>) -> Self {
        Self {
            namespace_path: namespace_path.into(),
            host_path: host_path.into(),
        }
    }
}

/// Private scratch/tmp mount inside the reified view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedScratchTmpMount {
    pub namespace_path: PathBuf,
}

/// Host-inspected Rustup metadata for an isolated native execution environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedRustupEnvironment {
    /// Selected non-secret settings copied into private Rustup scratch.
    pub settings: String,
    /// Original explicit Rustup selector, if present.
    pub toolchain_override: Option<String>,
    /// Validated proxy-only directories, preserving PATH spelling.
    pub proxy_mounts: Vec<ReifiedExecutionSubstrateMount>,
    /// Installed runtime roots projected independently of management state.
    pub toolchain_mounts: Vec<ReifiedExecutionSubstrateMount>,
    /// Frozen selection file identities, rechecked before command effects.
    pub metadata_hashes: Vec<(PathBuf, String)>,
    /// Frozen executable contents, rechecked before command effects.
    pub executable_hashes: Vec<(PathBuf, String)>,
    /// Frozen command lookup and provider classification, rechecked before effects.
    pub command_providers: Vec<ReifiedRustCommandProvider>,
    /// Present and absent visible Cargo configuration inputs, rechecked before effects.
    pub cargo_config_files: Vec<ReifiedCargoConfigInput>,
}

/// Host-inspected command lookup; this record conveys no mount authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedRustCommandProvider {
    /// Lookup spelling, or a verified standard provider canonical identity.
    pub executable: String,
    /// Ordered lookup PATH; empty for a fixed standard provider identity.
    pub path: String,
    /// Canonical provider, contents, and validated Rustup proxy classification.
    pub resolved: Option<(PathBuf, String, bool)>,
    /// Query admission relied on this proxy having no external physical links.
    pub requires_private_proxy_links: bool,
}

/// Visible Cargo configuration input; this snapshot conveys no mount authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedCargoConfigInput {
    /// Host path behind the configuration candidate.
    pub path: PathBuf,
    /// Validated backing root for bounded alias revalidation.
    pub root: PathBuf,
    /// Original native projection, retained for absolute-alias checks.
    pub namespace_root: PathBuf,
    /// Contents digest, or absence when the candidate did not exist.
    pub digest: Option<String>,
}

/// Whether a secret-guard mask inside a reified namespace covers a directory or file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReifiedSecretMaskKind {
    Directory,
    File,
}

impl ReifiedSecretMaskKind {
    /// Stable shell argument label for the Linux reified setup script.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Directory => "dir",
            Self::File => "file",
        }
    }
}

/// Path masked inside the reified namespace for Layer 1 exclusions or Layer 2 secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedSecretMask {
    pub path: PathBuf,
    pub kind: ReifiedSecretMaskKind,
}

/// Pure plan consumed by the future Linux namespace runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedNamespacePlan {
    pub declared_host_mounts: Vec<ReifiedHostMount>,
    pub execution_substrate: Vec<ReifiedExecutionSubstrateMount>,
    pub cwd: PathBuf,
    pub argv: Vec<String>,
    pub command_path: String,
    /// Projected read-only active package `scripts/` roots translated into the reified view.
    pub package_script_roots: Vec<PathBuf>,
    /// Layer 1 exclusions and Layer 2 secret files masked inside mounted trees.
    pub secret_masks: Vec<ReifiedSecretMask>,
    /// Host-inspected Rust inputs; neither agent state nor mount authority.
    pub rustup: Option<ReifiedRustupEnvironment>,
    pub scratch_tmp: ReifiedScratchTmpMount,
    pub network: NetworkPosture,
}

impl ReifiedNamespacePlan {
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn private_environment_root(&self) -> PathBuf {
        (0..=self.declared_host_mounts.len())
            .map(|index| {
                self.scratch_tmp
                    .namespace_path
                    .join(format!(".alan-env-{index}"))
            })
            .find(|candidate| {
                self.declared_host_mounts
                    .iter()
                    .all(|mount| !paths_overlap(candidate, &mount.namespace_path))
            })
            .unwrap_or_else(|| {
                self.scratch_tmp
                    .namespace_path
                    .join(format!(".alan-env-{}", self.declared_host_mounts.len()))
            })
    }

    /// Derive a plan from namespace mount authority and a projected host cwd.
    pub fn derive(input: ReifiedNamespacePlanInput) -> Result<Self, ReifiedNamespacePlanError> {
        let mut declared_host_mounts = Vec::new();
        let mut virtual_namespace_paths = Vec::new();
        for declaration in input.declarations {
            validate_namespace_path(&declaration.namespace_path)?;
            match declaration.source {
                ReifiedMountSource::Host(host_path) => {
                    let host_path =
                        validate_and_normalize_host_source_path(&host_path, "host mount")?;
                    declared_host_mounts.push(ReifiedHostMount {
                        namespace_path: declaration.namespace_path,
                        host_path,
                        access: declaration.access,
                    });
                }
                ReifiedMountSource::Virtual => {
                    virtual_namespace_paths.push(declaration.namespace_path);
                }
            }
        }
        let mut execution_substrate = input.execution_substrate;
        for mount in &mut execution_substrate {
            validate_namespace_path(&mount.namespace_path)?;
            mount.host_path =
                validate_and_normalize_host_source_path(&mount.host_path, "execution substrate")?;
        }
        validate_namespace_path(&input.scratch_tmp_namespace_path)?;
        validate_absolute_path(&input.cwd, "cwd")?;
        let projected_cwd = canonicalize_existing_host_path(&input.cwd);

        let mut namespace_paths = declared_host_mounts
            .iter()
            .map(|mount| mount.namespace_path.as_path())
            .collect::<Vec<_>>();
        namespace_paths.extend(virtual_namespace_paths.iter().map(|path| path.as_path()));
        validate_no_overlapping_namespace_paths(&namespace_paths)?;
        let mut substrate_paths = execution_substrate
            .iter()
            .map(|mount| mount.namespace_path.as_path())
            .collect::<Vec<_>>();
        substrate_paths.extend(virtual_namespace_paths.iter().map(PathBuf::as_path));
        validate_no_overlapping_namespace_paths(&substrate_paths)?;
        for mount in &declared_host_mounts {
            for substrate in &execution_substrate {
                if !read_only_projection_agrees(mount, substrate) {
                    validate_no_overlapping_namespace_paths(&[
                        &mount.namespace_path,
                        &substrate.namespace_path,
                    ])?;
                }
            }
        }
        validate_scratch_tmp_overlap(
            &input.scratch_tmp_namespace_path,
            &declared_host_mounts,
            &virtual_namespace_paths,
            &execution_substrate,
        )?;
        validate_no_mixed_access_host_mount_overlap(&declared_host_mounts)?;
        validate_no_writable_mount_over_execution_substrate(
            &declared_host_mounts,
            &execution_substrate,
        )?;

        let cwd = translate_host_path_with_mounts(&declared_host_mounts, &projected_cwd)
            .ok_or_else(|| ReifiedNamespacePlanError::CwdOutsideView {
                cwd: input.cwd.clone(),
            })?;
        let package_script_roots = input
            .package_script_roots
            .iter()
            .filter_map(|root| {
                let canonical = canonicalize_existing_host_path(root);
                translate_host_path_with_mounts(&declared_host_mounts, &canonical)
            })
            .collect();
        let mut raw_secret_masks = Vec::with_capacity(input.secret_masks.len());
        for mask in input.secret_masks {
            validate_absolute_path(&mask.path, "secret mask")?;
            let canonical = canonicalize_existing_host_path(&mask.path);
            for namespace_path in
                translate_all_host_paths_with_mounts(&declared_host_mounts, &canonical)
            {
                raw_secret_masks.push(ReifiedSecretMask {
                    path: namespace_path,
                    kind: mask.kind,
                });
            }
        }
        raw_secret_masks.sort_by(|a, b| {
            let kind_rank = |kind| match kind {
                ReifiedSecretMaskKind::Directory => 0u8,
                ReifiedSecretMaskKind::File => 1u8,
            };
            a.path
                .components()
                .count()
                .cmp(&b.path.components().count())
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| kind_rank(a.kind).cmp(&kind_rank(b.kind)))
        });
        let mut masked_dirs = std::collections::BTreeSet::new();
        let mut seen_masks = std::collections::BTreeSet::new();
        let mut secret_masks = Vec::with_capacity(raw_secret_masks.len());
        for mask in raw_secret_masks {
            if masked_dirs
                .iter()
                .any(|dir: &PathBuf| mask.path.starts_with(dir))
                || !seen_masks.insert(mask.path.clone())
            {
                continue;
            }
            if mask.kind == ReifiedSecretMaskKind::Directory {
                masked_dirs.insert(mask.path.clone());
            }
            secret_masks.push(mask);
        }

        Ok(Self {
            declared_host_mounts,
            execution_substrate,
            cwd,
            argv: input.argv,
            command_path: input.command_path,
            package_script_roots,
            secret_masks,
            rustup: input.rustup,
            scratch_tmp: ReifiedScratchTmpMount {
                namespace_path: input.scratch_tmp_namespace_path,
            },
            network: input.network,
        })
    }

    /// Build a plan for one explicit writable Host Mount.
    pub fn primary_mount(
        host_root: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        argv: Vec<String>,
        network: NetworkPosture,
    ) -> Result<Self, ReifiedNamespacePlanError> {
        let host_root = host_root.into();
        let input = ReifiedNamespacePlanInput::new(
            vec![ReifiedMountDeclaration::host(
                DEFAULT_PRIMARY_MOUNT_NAMESPACE_PATH,
                host_root,
                ReifiedMountAccess::ReadWrite,
            )],
            cwd,
            argv,
            network,
        );
        Self::derive(input)
    }

    /// Translate a projected host path into the reified namespace view.
    pub fn translate_projected_host_path(&self, host_path: &Path) -> Option<PathBuf> {
        if !host_path.is_absolute() || contains_parent_component(host_path) {
            return None;
        }

        let projected_host_path = canonicalize_existing_host_path(host_path);
        translate_host_path_with_mounts(&self.declared_host_mounts, &projected_host_path)
    }

    /// Return `PATH` with any active package `scripts/` roots appended after system entries.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn effective_command_path(&self) -> String {
        let mut entries: Vec<String> = self
            .command_path
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(ToString::to_string)
            .collect();
        for root in &self.package_script_roots {
            let rendered = root.display().to_string();
            if !entries.contains(&rendered) {
                entries.push(rendered);
            }
        }
        entries.join(":")
    }

    /// Return colon-separated `ALAN_PACKAGE_SCRIPTS` value for the reified child environment.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn package_scripts_env(&self) -> String {
        self.package_script_roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// Input used to derive a reified namespace plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReifiedNamespacePlanInput {
    pub declarations: Vec<ReifiedMountDeclaration>,
    pub cwd: PathBuf,
    pub argv: Vec<String>,
    pub command_path: String,
    pub package_script_roots: Vec<PathBuf>,
    /// Host paths masked inside mounted trees (Layer 1 exclusions and Layer 2 secrets).
    pub secret_masks: Vec<ReifiedSecretMask>,
    /// Optional Host inspection passed to the native runner without Host IO in plan derivation.
    pub rustup: Option<ReifiedRustupEnvironment>,
    pub network: NetworkPosture,
    pub execution_substrate: Vec<ReifiedExecutionSubstrateMount>,
    pub scratch_tmp_namespace_path: PathBuf,
}

impl ReifiedNamespacePlanInput {
    /// Create input with the default Linux execution substrate and scratch mount.
    pub fn new(
        declarations: Vec<ReifiedMountDeclaration>,
        cwd: impl Into<PathBuf>,
        argv: Vec<String>,
        network: NetworkPosture,
    ) -> Self {
        let execution_substrate = default_execution_substrate();
        let mut scratch = PathBuf::from(DEFAULT_SCRATCH_TMP_NAMESPACE_PATH);
        if declarations
            .iter()
            .any(|mount| mount.namespace_path == scratch)
        {
            // There are finitely many mount roots; one of these sibling names is free.
            scratch = (0..=declarations.len() + execution_substrate.len())
                .map(|index| PathBuf::from(format!("/.alan-tmp-{index}")))
                .find(|candidate| {
                    declarations
                        .iter()
                        .map(|mount| &mount.namespace_path)
                        .chain(
                            execution_substrate
                                .iter()
                                .map(|mount| &mount.namespace_path),
                        )
                        .filter(|path| path.as_path() != Path::new("/"))
                        .all(|path| !paths_overlap(path, candidate))
                })
                .unwrap_or_else(|| {
                    PathBuf::from(format!(
                        "/.alan-tmp-{}",
                        declarations.len() + execution_substrate.len()
                    ))
                });
        }
        Self {
            declarations,
            cwd: cwd.into(),
            argv,
            command_path: LINUX_REIFIED_COMMAND_PATH.to_string(),
            package_script_roots: Vec::new(),
            secret_masks: Vec::new(),
            rustup: None,
            network,
            execution_substrate,
            scratch_tmp_namespace_path: scratch,
        }
    }

    /// Preserve the explicitly selected command PATH; the native adapter validates visibility.
    pub fn with_command_path(mut self, path: impl Into<String>) -> Self {
        self.command_path = path.into();
        self
    }

    /// Carry active package `scripts/` directories into the reified child `PATH` and
    /// `ALAN_PACKAGE_SCRIPTS`.
    pub fn with_package_script_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.package_script_roots = roots;
        self
    }

    /// Mask Layer 1 exclusions and Layer 2 secret files inside mounted trees.
    pub fn with_secret_masks(mut self, masks: Vec<ReifiedSecretMask>) -> Self {
        self.secret_masks = masks;
        self
    }

    /// Override the read-only execution substrate list.
    pub fn with_execution_substrate(
        mut self,
        execution_substrate: Vec<ReifiedExecutionSubstrateMount>,
    ) -> Self {
        self.execution_substrate = execution_substrate;
        self
    }

    /// Override the scratch/tmp namespace path.
    pub fn with_scratch_tmp_namespace_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.scratch_tmp_namespace_path = path.into();
        self
    }
}

/// Stable default execution substrate. Each entry is mounted read-only by the runner.
pub fn default_execution_substrate() -> Vec<ReifiedExecutionSubstrateMount> {
    [
        ("/bin", "/bin"),
        ("/sbin", "/sbin"),
        ("/usr/bin", "/usr/bin"),
        ("/usr/sbin", "/usr/sbin"),
        ("/usr/local/bin", "/usr/local/bin"),
        ("/usr/local/sbin", "/usr/local/sbin"),
        ("/lib", "/lib"),
        ("/lib64", "/lib64"),
        ("/usr/lib", "/usr/lib"),
        ("/usr/libexec", "/usr/libexec"),
        ("/usr/lib64", "/usr/lib64"),
        ("/usr/local/lib", "/usr/local/lib"),
        ("/usr/local/lib64", "/usr/local/lib64"),
        ("/etc/ssl", "/etc/ssl"),
        ("/etc/alternatives", "/etc/alternatives"),
        ("/etc/hosts", "/etc/hosts"),
        ("/etc/resolv.conf", "/etc/resolv.conf"),
    ]
    .into_iter()
    .map(|(namespace_path, host_path)| {
        ReifiedExecutionSubstrateMount::new(namespace_path, host_path)
    })
    .collect()
}

/// Errors produced while deriving a pure reified namespace plan.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ReifiedNamespacePlanError {
    #[error("{kind} path must be absolute: {path:?}")]
    RelativePath { kind: &'static str, path: PathBuf },
    #[error("{kind} path must not contain '..': {path:?}")]
    ParentPath { kind: &'static str, path: PathBuf },
    #[error("namespace path must not be root")]
    RootNamespacePath,
    #[error("{kind} path must not be root")]
    RootHostSourcePath { kind: &'static str },
    #[error("namespace mount path overlaps another mount: {child:?} shadows {parent:?}")]
    NamespaceMountOverlap { parent: PathBuf, child: PathBuf },
    #[error(
        "read-only host mount {read_only_host_path:?} overlaps writable mount {writable_host_path:?}"
    )]
    ReadOnlyHostMountOverlapsWritableMount {
        read_only_host_path: PathBuf,
        writable_host_path: PathBuf,
    },
    #[error(
        "writable host mount {writable_host_path:?} overlaps execution substrate {substrate_host_path:?}"
    )]
    WritableHostMountOverlapsExecutionSubstrate {
        writable_host_path: PathBuf,
        substrate_host_path: PathBuf,
    },
    #[error("cwd is outside the reified host mount view: {cwd:?}")]
    CwdOutsideView { cwd: PathBuf },
}

fn translate_all_host_paths_with_mounts(
    mounts: &[ReifiedHostMount],
    host_path: &Path,
) -> Vec<PathBuf> {
    if !host_path.is_absolute() || contains_parent_component(host_path) {
        return Vec::new();
    }
    mounts
        .iter()
        .filter_map(|mount| {
            let suffix = host_path.strip_prefix(&mount.host_path).ok()?;
            if suffix.as_os_str().is_empty() {
                Some(mount.namespace_path.clone())
            } else {
                Some(mount.namespace_path.join(suffix))
            }
        })
        .collect()
}

pub(super) fn translate_host_path_with_mounts(
    mounts: &[ReifiedHostMount],
    host_path: &Path,
) -> Option<PathBuf> {
    if !host_path.is_absolute() || contains_parent_component(host_path) {
        return None;
    }

    let mount = mounts
        .iter()
        .filter(|mount| host_path.starts_with(&mount.host_path))
        .max_by_key(|mount| mount.host_path.components().count())?;
    let suffix = host_path.strip_prefix(&mount.host_path).ok()?;
    if suffix.as_os_str().is_empty() {
        Some(mount.namespace_path.clone())
    } else {
        Some(mount.namespace_path.join(suffix))
    }
}

fn validate_no_overlapping_namespace_paths(
    paths: &[&Path],
) -> Result<(), ReifiedNamespacePlanError> {
    for (index, &left) in paths.iter().enumerate() {
        for &right in &paths[index + 1..] {
            if left == right {
                return Err(ReifiedNamespacePlanError::NamespaceMountOverlap {
                    parent: left.to_path_buf(),
                    child: right.to_path_buf(),
                });
            }
            if right.starts_with(left) {
                return Err(ReifiedNamespacePlanError::NamespaceMountOverlap {
                    parent: left.to_path_buf(),
                    child: right.to_path_buf(),
                });
            }
            if left.starts_with(right) {
                return Err(ReifiedNamespacePlanError::NamespaceMountOverlap {
                    parent: right.to_path_buf(),
                    child: left.to_path_buf(),
                });
            }
        }
    }
    Ok(())
}

fn read_only_projection_agrees(
    mount: &ReifiedHostMount,
    substrate: &ReifiedExecutionSubstrateMount,
) -> bool {
    if mount.access.is_writable() {
        return false;
    }
    if let Ok(suffix) = mount.namespace_path.strip_prefix(&substrate.namespace_path) {
        return canonicalize_existing_host_path(&substrate.host_path.join(suffix))
            == mount.host_path;
    }
    if let Ok(suffix) = substrate.namespace_path.strip_prefix(&mount.namespace_path) {
        return canonicalize_existing_host_path(&mount.host_path.join(suffix))
            == substrate.host_path;
    }
    false
}

fn validate_scratch_tmp_overlap(
    scratch: &Path,
    host_mounts: &[ReifiedHostMount],
    virtual_mounts: &[PathBuf],
    substrate: &[ReifiedExecutionSubstrateMount],
) -> Result<(), ReifiedNamespacePlanError> {
    // Only explicit Host mounts strictly below scratch can be installed after
    // tmpfs. A grant covering scratch would be shadowed and must remain invalid.
    let paths = host_mounts
        .iter()
        .map(|mount| mount.namespace_path.as_path())
        .filter(|path| *path == scratch || !path.starts_with(scratch))
        .chain(virtual_mounts.iter().map(PathBuf::as_path))
        .chain(substrate.iter().map(|mount| mount.namespace_path.as_path()));
    for path in paths {
        validate_no_overlapping_namespace_paths(&[scratch, path])?;
    }
    Ok(())
}

fn validate_no_mixed_access_host_mount_overlap(
    mounts: &[ReifiedHostMount],
) -> Result<(), ReifiedNamespacePlanError> {
    for (index, left) in mounts.iter().enumerate() {
        for right in &mounts[index + 1..] {
            if !paths_overlap(&left.host_path, &right.host_path) {
                continue;
            }

            match (left.access.is_writable(), right.access.is_writable()) {
                (true, false) => {
                    return Err(
                        ReifiedNamespacePlanError::ReadOnlyHostMountOverlapsWritableMount {
                            read_only_host_path: right.host_path.clone(),
                            writable_host_path: left.host_path.clone(),
                        },
                    );
                }
                (false, true) => {
                    return Err(
                        ReifiedNamespacePlanError::ReadOnlyHostMountOverlapsWritableMount {
                            read_only_host_path: left.host_path.clone(),
                            writable_host_path: right.host_path.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn validate_no_writable_mount_over_execution_substrate(
    mounts: &[ReifiedHostMount],
    substrate: &[ReifiedExecutionSubstrateMount],
) -> Result<(), ReifiedNamespacePlanError> {
    for mount in mounts.iter().filter(|mount| mount.access.is_writable()) {
        for substrate_mount in substrate {
            if paths_overlap(&mount.host_path, &substrate_mount.host_path) {
                return Err(
                    ReifiedNamespacePlanError::WritableHostMountOverlapsExecutionSubstrate {
                        writable_host_path: mount.host_path.clone(),
                        substrate_host_path: substrate_mount.host_path.clone(),
                    },
                );
            }
        }
    }
    Ok(())
}

pub(super) fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn validate_namespace_path(path: &Path) -> Result<(), ReifiedNamespacePlanError> {
    validate_absolute_path(path, "namespace")?;
    if path == Path::new("/") {
        return Err(ReifiedNamespacePlanError::RootNamespacePath);
    }
    Ok(())
}

fn validate_and_normalize_host_source_path(
    path: &Path,
    kind: &'static str,
) -> Result<PathBuf, ReifiedNamespacePlanError> {
    validate_absolute_path(path, kind)?;
    let normalized = canonicalize_existing_host_path(path);
    if normalized == Path::new("/") {
        return Err(ReifiedNamespacePlanError::RootHostSourcePath { kind });
    }
    Ok(normalized)
}

pub(super) fn canonicalize_existing_host_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return canonical;
    }

    let mut ancestor = path.parent();
    while let Some(parent) = ancestor {
        if let Ok(canonical_parent) = dunce::canonicalize(parent)
            && let Ok(suffix) = path.strip_prefix(parent)
        {
            return canonical_parent.join(suffix);
        }
        ancestor = parent.parent();
    }

    path.to_path_buf()
}

fn validate_absolute_path(
    path: &Path,
    kind: &'static str,
) -> Result<(), ReifiedNamespacePlanError> {
    if !path.is_absolute() {
        return Err(ReifiedNamespacePlanError::RelativePath {
            kind,
            path: path.to_path_buf(),
        });
    }
    if contains_parent_component(path) {
        return Err(ReifiedNamespacePlanError::ParentPath {
            kind,
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

pub(super) fn contains_parent_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
