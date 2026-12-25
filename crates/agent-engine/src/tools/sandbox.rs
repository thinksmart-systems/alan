//! Native Tool adapter sandbox derived from explicit Host Mount grants.
//!
//! This sandbox only enforces that all operations happen within
//! the host_mount directory. No OS-level sandboxing (Landlock/Seatbelt).
//! Shell enforcement is intentionally limited to direct shell syntax, explicit
//! path-like argv references, redirection targets, and a curated set of common
//! direct interpreters. It does not infer utility-specific operand roles for
//! arbitrary bare tokens, and it does not inspect arbitrary program-internal
//! writes or dispatch, such as commands that mutate program-private state
//! without an explicit path operand (`git init`, `git add`, `git config
//! --local`), utility actions like `find -delete`, build or task runner
//! recipes, or utility-specific script/DSL modes such as `sed -f`.

mod command_guard;
mod command_interpreters;
pub(in crate::tools) mod command_options;
pub(in crate::tools) mod command_process;
pub(in crate::tools) mod command_wrappers;
mod path_literals;
mod path_safety;
mod program_command;
mod sandbox_spec;
mod shell_syntax;

pub use command_process::OutputProgressCallback;
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(in crate::tools) use command_wrappers::command_and_args;
pub use path_safety::PROTECTED_SUBPATHS;
pub use sandbox_spec::{NetworkPosture, SandboxHostMount, SandboxSpec};

#[cfg(test)]
use command_wrappers::{shell_wrapper_inline_script, validate_nested_command_evaluators};
use path_literals::lexically_normalize_path;
use path_safety::is_path_guard_reason;

use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(any(target_os = "linux", test))]
pub(in crate::tools) use shell_syntax::shell_commands;
pub(crate) use shell_syntax::{parse_standalone_cd, review_command};

const SANDBOX_BACKEND_PATH_GUARD: &str = "host_mount_path_guard";

/// How thoroughly to validate command paths. Under an OS sandbox the kernel
/// enforces host_mount containment, so only protected-subpath writes need the
/// parser; on the path-guard fallback the full syntactic checks apply.
#[derive(Debug, Clone, Copy)]
enum PathCheckMode {
    Full,
    ProtectedOnly,
}

/// Execution result from sandbox
#[derive(Debug, Clone)]
pub struct ExecResult {
    pub isolation: alan_agent_protocol::CommandIsolation,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Simple host_mount-only sandbox
#[derive(Debug, Clone)]
pub struct Sandbox {
    spec: SandboxSpec,
    excluded_host_roots: Vec<PathBuf>,
    /// Read-only native `scripts/` directories belonging to active packages on this Process.
    package_script_roots: Vec<PathBuf>,
    /// Host-staged CoW workspace trees explicitly allowed inside System Store workspaces.
    staged_workspace_roots: Vec<PathBuf>,
    /// Forces a specific backend instead of host detection (tests only).
    backend_override: Option<super::sandbox_backend::SandboxBackendKind>,
    /// Explicit invocation-only trust posture governing sandbox and guard enforcement.
    trust_posture: crate::policy::TrustPosture,
}

impl Sandbox {
    /// Create a new sandbox restricted to the given host_mount
    pub fn new(host_mount_root: PathBuf) -> Self {
        Self::from_spec(SandboxSpec::seed(host_mount_root))
    }

    /// Create a new sandbox from a projected confinement spec.
    pub fn from_spec(spec: SandboxSpec) -> Self {
        let spec = spec.exclude_explicit_mounts_from_read_denylist();
        assert!(
            !spec.readable_roots.is_empty(),
            "SandboxSpec requires at least one explicit Host Mount"
        );
        Self {
            spec,
            excluded_host_roots: Vec::new(),
            package_script_roots: Vec::new(),
            staged_workspace_roots: Vec::new(),
            backend_override: None,
            trust_posture: crate::policy::TrustPosture::Governed,
        }
    }

    /// Construct a sandbox pinned to a specific backend (tests only), so the
    /// path-guard parser can be exercised regardless of the host's OS sandbox.
    #[cfg(test)]
    pub fn with_backend(
        host_mount_root: PathBuf,
        backend: super::sandbox_backend::SandboxBackendKind,
    ) -> Self {
        Self::from_spec_with_backend(SandboxSpec::seed(host_mount_root), backend)
    }

    /// Construct a spec-based sandbox pinned to a specific backend (tests only).
    #[cfg(test)]
    pub fn from_spec_with_backend(
        spec: SandboxSpec,
        backend: super::sandbox_backend::SandboxBackendKind,
    ) -> Self {
        let spec = spec.exclude_explicit_mounts_from_read_denylist();
        assert!(
            !spec.readable_roots.is_empty(),
            "SandboxSpec requires at least one explicit Host Mount"
        );
        Self {
            spec,
            excluded_host_roots: Vec::new(),
            package_script_roots: Vec::new(),
            staged_workspace_roots: Vec::new(),
            backend_override: Some(backend),
            trust_posture: crate::policy::TrustPosture::Governed,
        }
    }

    /// Return the underlying projected confinement spec.
    pub fn spec(&self) -> &SandboxSpec {
        &self.spec
    }

    /// Configure explicit invocation trust posture on this sandbox.
    pub fn with_trust_posture(mut self, trust_posture: crate::policy::TrustPosture) -> Self {
        self.trust_posture = trust_posture;
        self
    }

    /// Return the active invocation trust posture on this sandbox.
    pub const fn trust_posture(&self) -> crate::policy::TrustPosture {
        self.trust_posture
    }

    /// Configure explicit trust posture on this sandbox (`ConfinedTrusted` vs `Governed`).
    pub fn with_explicit_trust(mut self, explicit_trust: bool) -> Self {
        self.trust_posture = if explicit_trust {
            crate::policy::TrustPosture::ConfinedTrusted
        } else {
            crate::policy::TrustPosture::Governed
        };
        self
    }

    /// Return whether explicit trust bypasses action approvals on this sandbox.
    pub fn explicit_trust(&self) -> bool {
        self.trust_posture.bypasses_action_approvals()
    }

    fn os_sandbox_or_explicit_trust(&self) -> bool {
        self.active_backend().is_os_enforced() || self.trust_posture.bypasses_action_approvals()
    }

    fn path_check_mode(&self) -> PathCheckMode {
        if self.os_sandbox_or_explicit_trust() {
            PathCheckMode::ProtectedOnly
        } else {
            PathCheckMode::Full
        }
    }

    /// Exclude other Host grants outside this sandbox's active roots.
    /// The Host adapter supplies these roots from the current grant projection.
    pub fn with_excluded_host_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.excluded_host_roots = roots;
        self
    }

    /// Project active package `scripts/` directories read-only onto the shell's `PATH`
    /// and `ALAN_PACKAGE_SCRIPTS` environment variable without widening write authority.
    pub fn with_package_script_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.package_script_roots = roots;
        self
    }

    /// Return the projected read-only package `scripts/` roots for this sandbox.
    pub fn package_script_roots(&self) -> &[PathBuf] {
        &self.package_script_roots
    }

    /// Carve out explicitly Host-staged CoW workspace roots (under System Store
    /// `workspaces/`) from ancestor Layer 1 read-deny rules without weakening
    /// sibling or parent `~/Library` / `System Store` denials.
    pub fn with_staged_workspace_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.staged_workspace_roots = roots;
        self
    }

    pub(super) fn is_in_package_script_roots(&self, path: &Path) -> bool {
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        self.package_script_roots
            .iter()
            .any(|root| self.is_path_in_root(&absolute_path, root))
    }

    fn primary_host_root(&self) -> &Path {
        &self.spec.readable_roots[0]
    }

    fn allowed_roots_label(&self) -> String {
        self.spec
            .readable_roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The backend in effect (override for tests, else host detection).
    fn active_backend(&self) -> super::sandbox_backend::SandboxBackendKind {
        self.backend_override
            .unwrap_or_else(super::sandbox_backend::detect_backend)
    }

    /// Pin the backend verified for this launch. A later probe must never
    /// replace an enforcing backend with the path guard.
    pub fn verify_native(
        mut self,
        minimum: Option<alan_agent_protocol::ExecutionIsolation>,
    ) -> Result<Self> {
        use alan_agent_protocol::ExecutionIsolation;
        match minimum {
            None => {}
            Some(ExecutionIsolation::Oci) => {
                return Err(anyhow!("rootless OCI required, native execution denied"));
            }
            Some(ExecutionIsolation::Microvm) => {
                return Err(anyhow!("microVM required, native execution denied"));
            }
            Some(ExecutionIsolation::Sandbox) => {
                let backend = self.active_backend();
                anyhow::ensure!(
                    !self.trust_posture.is_unsandboxed_host_account() && backend.is_os_enforced(),
                    "required OS sandbox unavailable"
                );
                self.backend_override = Some(backend);
            }
        }
        Ok(self)
    }

    /// Name of the active sandbox backend.
    pub fn backend_name(&self) -> &'static str {
        self.active_backend().name()
    }

    /// Name of the built-in host_mount path guard backend.
    pub const fn backend_name_static() -> &'static str {
        SANDBOX_BACKEND_PATH_GUARD
    }

    /// Return a stable rejection reason when a bash command shape is incompatible
    /// with the host_mount path guard backend.
    pub fn bash_preflight_reason(cmd: &str) -> Option<String> {
        command_guard::validate_bash_command_shape(cmd)
            .err()
            .map(|err| err.to_string())
    }

    /// Return a stable routing reason when a bash command targets local paths
    /// outside the current host_mount.
    pub fn bash_path_guard_reason(&self, cmd: &str, cwd: &Path) -> Option<String> {
        if !self.command_cwd_is_authorized(cwd, None) {
            return Some(format!(
                "Working directory outside host_mount roots: {} (allowed roots: {})",
                cwd.display(),
                self.allowed_roots_label()
            ));
        }

        match self.validate_command_paths(cmd, cwd, self.path_check_mode(), None) {
            Ok(()) => None,
            Err(err) => {
                let reason = err.to_string();
                is_path_guard_reason(&reason).then_some(reason)
            }
        }
    }

    fn command_cwd_is_authorized(
        &self,
        cwd: &Path,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> bool {
        if matches!(capability, Some(alan_agent_protocol::ToolCapability::Read))
            || self.active_backend()
                == super::sandbox_backend::SandboxBackendKind::LinuxReifiedNamespace
        {
            self.is_readable(cwd)
        } else {
            self.is_writable(cwd)
        }
    }

    /// Check if a path is within the host_mount seed root or another writable root.
    pub fn is_writable(&self, path: &Path) -> bool {
        // Try to get absolute path
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        self.spec
            .writable_roots
            .iter()
            .any(|root| self.is_path_in_root(&absolute_path, root))
    }

    /// Check whether a path is reachable through an explicit Host Mount.
    pub fn is_readable(&self, path: &Path) -> bool {
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        self.spec
            .readable_roots
            .iter()
            .any(|root| self.is_path_in_root(&absolute_path, root))
    }

    fn is_path_in_root(&self, absolute_path: &Path, root: &Path) -> bool {
        let canonical_root = self
            .canonicalize(root)
            .unwrap_or_else(|_| lexically_normalize_path(root));
        let normalized_root = lexically_normalize_path(root);

        // For existing paths, use canonical path
        if absolute_path.exists() {
            let canonical_path = self
                .canonicalize(absolute_path)
                .unwrap_or_else(|_| lexically_normalize_path(absolute_path));
            let normalized_path = lexically_normalize_path(&canonical_path);
            return canonical_path.starts_with(&canonical_root)
                || normalized_path.starts_with(&normalized_root);
        }

        // For new files, check that existing parent directories are within an
        // allowed writable root.
        let mut current = absolute_path.parent();
        while let Some(parent) = current {
            if parent.exists() {
                let canonical_parent = self
                    .canonicalize(parent)
                    .unwrap_or_else(|_| lexically_normalize_path(parent));
                let normalized_parent = lexically_normalize_path(&canonical_parent);
                return canonical_parent.starts_with(&canonical_root)
                    || normalized_parent.starts_with(&normalized_root);
            }
            current = parent.parent();
        }

        // If no parent exists, check if the path itself starts with the allowed root.
        let normalized_path = lexically_normalize_path(absolute_path);
        normalized_path.starts_with(&canonical_root)
            || normalized_path.starts_with(&normalized_root)
    }

    /// Read a file within the host_mount
    pub async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        if !self.is_readable(path) {
            return Err(anyhow!(
                "Path outside host_mount roots: {} (allowed roots: {})",
                path.display(),
                self.allowed_roots_label()
            ));
        }
        self.ensure_path_not_read_denied(path, "read")?;
        self.ensure_path_not_layer2_secret(path, "read")?;

        tokio::fs::read(path)
            .await
            .map_err(|e| anyhow!("Failed to read file: {}", e))
    }

    /// Read file as string
    pub async fn read_string(&self, path: &Path) -> Result<String> {
        let bytes = self.read(path).await?;
        String::from_utf8(bytes).map_err(|e| anyhow!("Invalid UTF-8: {}", e))
    }

    /// Write a file within the host_mount
    pub async fn write(&self, path: &Path, content: &[u8]) -> Result<()> {
        if !self.is_writable(path) {
            return Err(anyhow!(
                "Path outside host_mount roots: {} (allowed roots: {})",
                path.display(),
                self.allowed_roots_label()
            ));
        }
        self.ensure_path_not_read_denied(path, "write")?;
        self.ensure_path_not_layer2_secret(path, "write")?;
        self.ensure_path_not_protected(path, "write")?;
        self.ensure_path_not_multiply_linked(path, "write")?;

        // Create parent directories if needed
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        tokio::fs::write(path, content)
            .await
            .map_err(|e| anyhow!("Failed to write file: {}", e))
    }

    /// Execute a command within the host_mount
    pub async fn exec(&self, cmd: &str, cwd: &Path) -> Result<ExecResult> {
        self.exec_with_timeout_and_capability(cmd, cwd, None, None)
            .await
    }

    /// Execute a command within the host_mount with an optional timeout.
    pub async fn exec_with_timeout(
        &self,
        cmd: &str,
        cwd: &Path,
        timeout: Option<Duration>,
    ) -> Result<ExecResult> {
        self.exec_with_timeout_and_capability(cmd, cwd, timeout, None)
            .await
    }

    /// Execute a command within the host_mount with path-guard checks.
    pub async fn exec_with_timeout_and_capability(
        &self,
        cmd: &str,
        cwd: &Path,
        timeout: Option<Duration>,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<ExecResult> {
        self.exec_with_timeout_capability_and_progress(cmd, cwd, timeout, capability, None)
            .await
    }

    /// Execute a command within the host_mount, optionally streaming incremental
    /// bounded `(stdout_tail, stderr_tail, truncated)` snapshots while running.
    pub async fn exec_with_timeout_capability_and_progress(
        &self,
        cmd: &str,
        cwd: &Path,
        timeout: Option<Duration>,
        capability: Option<alan_agent_protocol::ToolCapability>,
        progress: Option<command_process::OutputProgressCallback>,
    ) -> Result<ExecResult> {
        if self.trust_posture.is_unsandboxed_host_account() {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.arg("-p").arg("-c").arg(cmd);
            command.current_dir(cwd);
            self.apply_package_script_env(&mut command);
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let output =
                command_process::output_with_progress(command, timeout, None, progress).await?;
            return Ok(ExecResult {
                isolation: alan_agent_protocol::CommandIsolation {
                    required: None,
                    actual: "unsandboxed-host-account".into(),
                    workspace: "Host cwd".into(),
                    services: vec![],
                },
                stdout: String::from_utf8_lossy(&output.stdout).to_string(),
                stderr: String::from_utf8_lossy(&output.stderr).to_string(),
                exit_code: output.status.code().unwrap_or(-1),
            });
        }

        if !self.command_cwd_is_authorized(cwd, capability) {
            return Err(anyhow!(
                "Working directory outside host_mount roots: {} (allowed roots: {})",
                cwd.display(),
                self.allowed_roots_label()
            ));
        }
        self.ensure_path_not_protected(cwd, "process cwd")?;

        if self.os_sandbox_or_explicit_trust() {
            // An OS-enforced backend (Seatbelt, Landlock, LinuxReifiedNamespace)
            // or explicit trust confines host_mount writes/network at the kernel
            // boundary, so shell expansion (`$VAR`, `$(...)`, backticks), globs,
            // brace expansion, and shell wrappers are permitted while protected
            // `.git`/`.alan`/`.agents` subpaths and literal out-of-mount paths
            // remain guarded in ProtectedOnly mode.
            self.validate_command_paths(cmd, cwd, PathCheckMode::ProtectedOnly, capability)?;
        } else {
            // Unconfined host_mount_path_guard fallback without explicit trust:
            // keep full static shell feature and shape guards.
            self.validate_shell_features(cmd)?;
            self.validate_command_paths(cmd, cwd, PathCheckMode::Full, capability)?;
        }

        // In Governed mode, a command only reaches execution after policy/reviewer/human
        // clearance, so an approved network command lifts network confinement.
        // In ConfinedTrusted (`--trust`), per-action prompts are bypassed, so OS network
        // confinement MUST NOT be silently widened beyond the SandboxSpec posture.
        let allow_network = self.spec.network.allows_network()
            || (!self.trust_posture.bypasses_action_approvals()
                && matches!(
                    capability,
                    Some(alan_agent_protocol::ToolCapability::Network)
                ));
        let backend = self.active_backend();
        if !allow_network
            && !backend.is_os_enforced()
            && self.trust_posture.bypasses_action_approvals()
            && matches!(
                capability,
                Some(alan_agent_protocol::ToolCapability::Network)
            )
        {
            return Err(anyhow!(
                "network access is confined under `--trust` without an OS network sandbox"
            ));
        }
        if !self.excluded_host_roots.is_empty()
            && !matches!(
                backend,
                super::sandbox_backend::SandboxBackendKind::Seatbelt
                    | super::sandbox_backend::SandboxBackendKind::LinuxReifiedNamespace
            )
        {
            return Err(anyhow!(
                "This backend cannot isolate inactive Host Mount reads"
            ));
        }
        if matches!(
            backend,
            super::sandbox_backend::SandboxBackendKind::LinuxReifiedNamespace
        ) {
            return self
                .exec_reified_namespace(cmd, cwd, timeout, allow_network)
                .await;
        }

        let sandbox_for_build = self.clone();
        let cmd_owned = cmd.to_string();
        let cwd_owned = cwd.to_path_buf();
        let mut command = tokio::task::spawn_blocking(move || {
            sandbox_for_build.build_confined_command(&cmd_owned, &cwd_owned, allow_network, backend)
        })
        .await
        .map_err(|err| anyhow!("failed to build confined command on blocking pool: {err}"))??;
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output =
            command_process::output_with_progress(command, timeout, None, progress).await?;

        Ok(ExecResult {
            isolation: alan_agent_protocol::CommandIsolation {
                required: None,
                actual: backend.name().into(),
                workspace: "Process mount".into(),
                services: vec![],
            },
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            exit_code: output.status.code().unwrap_or(-1),
        })
    }

    /// Build the shell command, confined by an OS sandbox backend when one is
    /// available. On macOS with Seatbelt this wraps the shell in `sandbox-exec`
    /// with a host_mount-write/no-network profile; otherwise it runs the shell
    /// directly under the best-effort path guard.
    fn build_confined_command(
        &self,
        cmd: &str,
        cwd: &Path,
        allow_network: bool,
        backend: super::sandbox_backend::SandboxBackendKind,
    ) -> Result<tokio::process::Command> {
        // Pin the system shell; -p ignores inherited shell functions/startup hooks.
        // Disable pathname expansion (-f) only on the untrusted path-guard fallback.
        let mut argv = vec![std::ffi::OsString::from("-p")];
        if !backend.is_os_enforced() && !self.trust_posture.bypasses_action_approvals() {
            argv.push(std::ffi::OsString::from("-f"));
        }
        argv.push(std::ffi::OsString::from("-c"));
        argv.push(std::ffi::OsString::from(cmd));
        self.build_confined_argv(Path::new("/bin/sh"), &argv, cwd, allow_network, backend)
    }

    async fn exec_reified_namespace(
        &self,
        cmd: &str,
        cwd: &Path,
        timeout: Option<Duration>,
        allow_network: bool,
    ) -> Result<ExecResult> {
        let sandbox_for_plan = self.clone();
        let cmd_owned = cmd.to_string();
        let cwd_owned = cwd.to_path_buf();
        let input = tokio::task::spawn_blocking(move || {
            sandbox_for_plan.reified_namespace_input_for_command(
                &cmd_owned,
                &cwd_owned,
                allow_network,
            )
        })
        .await
        .map_err(|err| {
            anyhow!("failed to build reified namespace input on blocking pool: {err}")
        })??;
        #[cfg(target_os = "linux")]
        let input = super::reified_namespace::configure_linux_command_environment(
            input,
            shell_commands(cmd)?,
        )
        .await
        .map_err(|reason| anyhow!("linux command environment unavailable: {reason}"))?;
        let plan = super::reified_namespace::ReifiedNamespacePlan::derive(input)
            .map_err(|err| anyhow!("failed to build reified namespace plan: {err}"))?;
        let runner = super::reified_namespace::LinuxReifiedNamespaceRunner::with_fallback_backend(
            super::sandbox_backend::detect_projection_backend(),
        );
        runner
            .run_cancellable(&plan, timeout)
            .await
            .map_err(anyhow::Error::from)
    }

    fn reified_namespace_input_for_command(
        &self,
        cmd: &str,
        cwd: &Path,
        allow_network: bool,
    ) -> Result<super::reified_namespace::ReifiedNamespacePlanInput> {
        let cwd = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            self.primary_host_root().join(cwd)
        };
        let network = if allow_network {
            NetworkPosture::Allow
        } else {
            NetworkPosture::Deny
        };
        let host_roots = self
            .spec
            .host_mounts
            .iter()
            .map(|grant| grant.host_path.clone())
            .collect::<Vec<_>>();
        let mut exempt_roots = self.staged_workspace_roots.clone();
        exempt_roots.extend(self.package_script_roots.iter().cloned());
        let secret_masks = super::sandbox_backend::collect_reified_secret_masks(
            &host_roots,
            &self.spec.read_denylist,
            &self.spec.writable_roots,
            &exempt_roots,
        )
        .map_err(|err| anyhow!("failed to build reified secret-guard masks: {err}"))?;
        Ok(super::reified_namespace::ReifiedNamespacePlanInput::new(
            self.reified_mount_declarations(),
            cwd,
            vec![
                "/bin/sh".to_string(),
                "-p".to_string(),
                "-c".to_string(),
                cmd.to_string(),
            ],
            network,
        )
        .with_package_script_roots(self.package_script_roots.clone())
        .with_secret_masks(secret_masks))
    }

    fn reified_mount_declarations(&self) -> Vec<super::reified_namespace::ReifiedMountDeclaration> {
        self.spec
            .host_mounts
            .iter()
            .map(|grant| {
                super::reified_namespace::ReifiedMountDeclaration::host(
                    &grant.host_path,
                    grant.host_path.clone(),
                    match grant.access {
                        super::reified_namespace::ReifiedMountAccess::ReadOnly => {
                            super::reified_namespace::ReifiedMountAccess::ReadOnly
                        }
                        super::reified_namespace::ReifiedMountAccess::ReadWrite => {
                            super::reified_namespace::ReifiedMountAccess::ReadWrite
                        }
                    },
                )
            })
            .collect()
    }

    /// List directory contents
    pub async fn list_dir(&self, path: &Path) -> Result<Vec<tokio::fs::DirEntry>> {
        if !self.is_readable(path) {
            return Err(anyhow!(
                "Path outside host_mount roots: {} (allowed roots: {})",
                path.display(),
                self.allowed_roots_label()
            ));
        }
        self.ensure_path_not_read_denied(path, "list directory")?;

        let mut entries = Vec::new();
        let mut dir = tokio::fs::read_dir(path).await?;
        while let Some(entry) = dir.next_entry().await? {
            if self
                .ensure_path_not_read_denied(&entry.path(), "list directory")
                .is_ok()
            {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        Ok(dunce::canonicalize(path)?)
    }

    /// Return a concise, non-leaking diagnostic hint when a command fails due
    /// to an OS sandbox read denial under the user's home directory.
    pub fn sensitive_read_deny_hint(&self, stderr: &str) -> Option<String> {
        self.sensitive_read_deny_hint_with_home(stderr, dirs::home_dir().as_deref())
    }

    pub(super) fn sensitive_read_deny_hint_with_home(
        &self,
        stderr: &str,
        home_dir: Option<&Path>,
    ) -> Option<String> {
        if self.trust_posture.is_unsandboxed_host_account() || self.spec.read_denylist.is_empty() {
            return None;
        }
        let stderr_lower = stderr.to_ascii_lowercase();
        if !stderr_lower.contains("operation not permitted")
            && !stderr_lower.contains("permission denied")
        {
            return None;
        }
        let home = home_dir?;
        let home_variants = comparable_path_variants(home);

        let mut best_match: Option<(usize, String)> = None;
        for deny_path in &self.spec.read_denylist {
            let deny_variants = comparable_path_variants(deny_path);
            let Some(matched_len) = deny_variants
                .iter()
                .filter_map(|variant| {
                    let needle = variant.to_str()?;
                    stderr_contains_path_prefix(stderr, needle).then_some(needle.len())
                })
                .max()
            else {
                continue;
            };
            let Some(rel) = relative_suffix_under_home(&deny_variants, &home_variants) else {
                continue;
            };
            let replace = match &best_match {
                Some((best_len, best_rel)) => {
                    matched_len > *best_len
                        || (matched_len == *best_len
                            && rel == ".config/gh"
                            && best_rel != ".config/gh")
                }
                None => true,
            };
            if replace {
                best_match = Some((matched_len, rel));
            }
        }

        let (_, rel) = best_match?;
        if rel == ".config/gh" {
            Some(
                "hint: OS sandbox blocks host credentials (~/.config/gh). Mount /mnt/github (--fileserver github-fileserver:ro:net), pass a scoped GH_TOKEN, or run with --unsafe-host-account."
                    .to_string(),
            )
        } else {
            Some(format!(
                "hint: OS sandbox blocks host credentials (~/{rel}). Pass explicit scoped credentials or run with --unsafe-host-account."
            ))
        }
    }
}

fn canonicalize_preserving_missing_suffix(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return Some(canonical);
    }
    let mut suffix = Vec::new();
    let mut current = Some(path);
    while let Some(candidate) = current {
        if let Ok(canonical_ancestor) = dunce::canonicalize(candidate) {
            let mut resolved = canonical_ancestor;
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return Some(resolved);
        }
        let file_name = candidate.file_name()?;
        suffix.push(file_name.to_os_string());
        current = candidate.parent();
    }
    None
}

pub(super) fn comparable_path_variants(path: &Path) -> Vec<PathBuf> {
    let normalized = lexically_normalize_path(path);
    let mut variants = vec![normalized.clone()];
    if let Some(canonical) = canonicalize_preserving_missing_suffix(&normalized)
        && !variants.contains(&canonical)
    {
        variants.push(canonical);
    }
    variants
}

pub(super) fn is_cargo_credentials_deny_path(deny: &Path) -> bool {
    let deny_parts: Vec<&str> = deny
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    deny_parts.len() >= 2
        && component_matches(".cargo", deny_parts[deny_parts.len() - 2])
        && component_matches("credentials", deny_parts[deny_parts.len() - 1])
}

pub(super) fn path_matches_read_deny_entry(
    candidate: &Path,
    deny: &Path,
    wildcard_tail: bool,
) -> bool {
    let candidate_parts: Vec<&str> = candidate
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    let deny_parts: Vec<&str> = deny
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    if candidate.is_absolute() != deny.is_absolute()
        || deny_parts.is_empty()
        || candidate_parts.len() < deny_parts.len()
    {
        return false;
    }
    let cargo_credentials_wildcard = wildcard_tail
        || (deny_parts.len() >= 2
            && component_matches(".cargo", deny_parts[deny_parts.len() - 2])
            && component_matches("credentials", deny_parts[deny_parts.len() - 1]));
    deny_parts.iter().enumerate().all(|(idx, expected)| {
        let actual = candidate_parts[idx];
        if cargo_credentials_wildcard && idx + 1 == deny_parts.len() {
            component_starts_with(expected, actual)
        } else {
            component_matches(expected, actual)
        }
    })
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

pub(super) fn path_matches_read_denylist(path: &Path, read_denylist: &[PathBuf]) -> bool {
    let path_variants = comparable_path_variants(path);
    read_denylist.iter().any(|deny_path| {
        let wildcard = is_cargo_credentials_deny_path(deny_path);
        let deny_variants = comparable_path_variants(deny_path);
        path_variants.iter().any(|candidate| {
            deny_variants
                .iter()
                .any(|deny| path_matches_read_deny_entry(candidate, deny, wildcard))
        })
    })
}

fn relative_suffix_under_home(
    deny_variants: &[PathBuf],
    home_variants: &[PathBuf],
) -> Option<String> {
    for deny in deny_variants {
        for home in home_variants {
            if let Ok(rel) = deny.strip_prefix(home)
                && !rel.as_os_str().is_empty()
            {
                return Some(rel.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn stderr_contains_path_prefix(stderr: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    stderr.match_indices(needle).any(|(start, _)| {
        let prefix = &stderr[..start];
        let suffix = &stderr[start + needle.len()..];
        has_leading_path_boundary(prefix) && has_trailing_path_boundary(suffix)
    })
}

fn has_leading_path_boundary(prefix: &str) -> bool {
    prefix.is_empty()
        || prefix.ends_with("file://")
        || prefix.chars().next_back().is_some_and(|ch| {
            ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, ':' | '\'' | '"' | '`' | '(' | '[' | '{' | '=' | '<')
        })
}

fn has_trailing_path_boundary(suffix: &str) -> bool {
    suffix.is_empty()
        || suffix.chars().next().is_some_and(|ch| {
            ch == std::path::MAIN_SEPARATOR
                || ch == '/'
                || ch.is_whitespace()
                || ch.is_control()
                || matches!(
                    ch,
                    ':' | '\'' | '"' | '`' | ')' | ']' | '}' | ',' | ';' | '>'
                )
        })
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;
