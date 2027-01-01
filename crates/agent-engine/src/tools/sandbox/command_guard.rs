use super::command_interpreters;
use super::command_wrappers::{
    lenient_shell_wrapper_inline_script, shell_wrapper_inline_script,
    validate_direct_command_shapes, validate_nested_command_evaluators,
};
use super::path_literals::{
    TokenPathRole, absolute_path_literal_candidates, is_allowed_absolute_command_path,
    is_file_redirection_operator, looks_like_bare_protected_subpath_token, looks_like_path_token,
    path_like_subtokens, token_path_role,
};
use super::path_safety::{existing_regular_file_has_multiple_links, protected_path_component};
use super::secret_rules::{
    PathResolutionCache, comparable_path_variants_cached, lexically_normalize_path,
    resolve_path_expanding_symlinks,
};
use super::shell_syntax::{
    ShellToken, normalize_shell_line_continuations, shell_commands, shell_tokens_with_spans,
    validate_shell_features,
};
use super::{PathCheckMode, Sandbox};
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

impl Sandbox {
    pub(super) fn validate_command_paths(
        &self,
        cmd: &str,
        cwd: &Path,
        mode: PathCheckMode,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<()> {
        let protected_only = matches!(mode, PathCheckMode::ProtectedOnly);
        let normalized = normalize_shell_line_continuations(cmd);
        let trimmed = normalized.trim();
        if trimmed.is_empty() {
            return if protected_only {
                Ok(())
            } else {
                Err(anyhow!("Command cannot be empty"))
            };
        }

        // In ProtectedOnly mode an unparseable shape is tolerated (the OS sandbox
        // or explicit trust governs execution), while parseable protected-subpath
        // and literal path containment checks still run below.
        let tokens = match shell_tokens_with_spans(trimmed) {
            Ok(tokens) => tokens,
            Err(err) => return if protected_only { Ok(()) } else { Err(err) },
        };
        let commands = match shell_commands(trimmed) {
            Ok(commands) => commands,
            Err(err) => return if protected_only { Ok(()) } else { Err(err) },
        };
        // Under ProtectedOnly (OS-enforced or explicit trust), do not reject
        // shell wrappers/evaluators statically, but extract inline `sh`/`bash`/
        // `zsh`/`eval` scripts leniently so protected `.git`/`.alan`/`.agents`
        // subpaths and out-of-mount literal reads inside wrappers remain guarded.
        if protected_only {
            for words in &commands {
                if let Some(inner) = lenient_shell_wrapper_inline_script(words) {
                    self.validate_command_paths(
                        &inner,
                        cwd,
                        PathCheckMode::ProtectedOnly,
                        capability,
                    )?;
                }
            }
        } else {
            self.validate_direct_command_shapes(&commands)?;
            self.validate_nested_command_evaluators(&commands)?;
            for words in &commands {
                if let Some(inner) = shell_wrapper_inline_script(words)? {
                    self.validate_command_paths(&inner, cwd, PathCheckMode::Full, capability)?;
                }
            }
        }

        let allow_system_tools =
            protected_only && self.active_backend() == crate::tools::SandboxBackendKind::Seatbelt;
        let tokens = tokens
            .iter()
            .map(|token| (token, token_path_role(trimmed, token, allow_system_tools)))
            .collect::<Vec<_>>();
        let mut redirection_operator: Option<&str> = None;
        for &(token, role) in &tokens {
            let token = &token.decoded;
            if let Some(operator) = redirection_operator.take() {
                self.validate_redirection_target(token, cwd, operator)?;
                continue;
            }

            if is_file_redirection_operator(token) {
                redirection_operator = Some(token.as_str());
                continue;
            }

            let check_token = matches!(role, TokenPathRole::Check | TokenPathRole::Read)
                || (!protected_only && role == TokenPathRole::InlineCode);
            if !check_token {
                continue;
            }
            let capability = role.capability(capability, self.os_sandbox_or_explicit_trust());
            for candidate in path_like_subtokens(token) {
                self.validate_command_path_candidate(candidate, cwd, capability)?;
            }
        }

        self.validate_absolute_path_literals(&tokens, cwd, mode, capability)?;

        Ok(())
    }

    fn validate_direct_command_shapes(&self, commands: &[Vec<String>]) -> Result<()> {
        validate_direct_command_shapes(commands, self.backend_name())
    }

    pub(super) fn validate_shell_features(&self, cmd: &str) -> Result<()> {
        validate_shell_features(cmd, self.backend_name())
    }

    fn validate_nested_command_evaluators(&self, commands: &[Vec<String>]) -> Result<()> {
        validate_nested_command_evaluators(commands, self.backend_name())
    }

    pub(super) fn ensure_path_not_protected(&self, path: &Path, action: &str) -> Result<()> {
        let resolved_path = self.resolve_path_or_fail_closed(path, action)?;
        if let Some(component) = self.protected_subpath_component_resolved(&resolved_path) {
            return Err(anyhow!(
                "Sandbox backend {} blocks {} under protected subpath {}: {}",
                self.backend_name(),
                action,
                component,
                path.display()
            ));
        }
        Ok(())
    }

    pub(super) fn ensure_path_not_multiply_linked(&self, path: &Path, action: &str) -> Result<()> {
        if existing_regular_file_has_multiple_links(path)? {
            return Err(anyhow!(
                "Sandbox backend {} blocks {} via multiply-linked file because hardlink aliases cannot be validated safely: {}",
                self.backend_name(),
                action,
                path.display()
            ));
        }
        Ok(())
    }

    pub(super) fn ensure_path_not_layer2_secret(&self, path: &Path, action: &str) -> Result<()> {
        if self.trust_posture.is_unsandboxed_host_account() {
            return Ok(());
        }
        let resolved = self.resolve_path_or_fail_closed(path, action)?;
        let redacted_name = [path, resolved.as_path()]
            .into_iter()
            .find_map(|candidate| {
                let name = candidate.file_name()?.to_str()?;
                super::SandboxSpec::is_layer2_secret_filename(name).then_some(name.to_string())
            });
        if let Some(name) = redacted_name {
            return Err(anyhow!(
                "secret-redacted: {action} on '{name}' requires explicit single-use human confirmation"
            ));
        }
        Ok(())
    }

    pub(super) fn ensure_path_not_read_denied(&self, path: &Path, action: &str) -> Result<()> {
        let resolved_path = self.resolve_path_or_fail_closed(path, action)?;
        let lexical_path = lexically_normalize_path(&if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        });
        // Memoize filesystem lookups for this single candidate check so deny
        // entries sharing a common ancestor do not re-walk the same symlink
        // chains. The cache is local to this check and never reused across
        // checks, so live symlink changes are observed on the next check.
        let mut cache = PathResolutionCache::default();
        for deny_path in &self.spec.read_denylist {
            let wildcard = super::is_cargo_credentials_deny_path(deny_path);
            let deny_variants = comparable_path_variants_cached(deny_path, &mut cache);
            let matched = deny_variants.iter().any(|deny| {
                super::path_matches_read_deny_entry(&resolved_path, deny, wildcard)
                    || super::path_matches_read_deny_entry(&lexical_path, deny, wildcard)
            });
            if matched
                && !self.staged_workspace_exempts_ancestor(
                    &resolved_path,
                    &deny_variants,
                    wildcard,
                    &mut cache,
                )
            {
                return Err(anyhow!(
                    "Sandbox backend {} blocks {} under sensitive read-deny path: {}",
                    self.backend_name(),
                    action,
                    path.display()
                ));
            }
        }
        Ok(())
    }

    fn staged_workspace_exempts_ancestor(
        &self,
        resolved_path: &Path,
        deny_variants: &[PathBuf],
        wildcard: bool,
        cache: &mut PathResolutionCache,
    ) -> bool {
        self.staged_workspace_roots
            .iter()
            .chain(&self.package_script_roots)
            .any(|workspace_root| {
                let ws_variants = comparable_path_variants_cached(workspace_root, cache);
                let path_in_ws = ws_variants
                    .iter()
                    .any(|ws| super::path_matches_read_deny_entry(resolved_path, ws, false));
                let deny_is_ancestor = ws_variants.iter().any(|ws| {
                    deny_variants
                        .iter()
                        .any(|deny| super::path_matches_read_deny_entry(ws, deny, wildcard))
                });
                path_in_ws && deny_is_ancestor
            })
    }

    fn protected_subpath_component_resolved(&self, resolved_path: &Path) -> Option<&'static str> {
        for root in &self.spec.writable_roots {
            let canonical_root = self
                .canonicalize(root)
                .unwrap_or_else(|_| lexically_normalize_path(root));
            let normalized_root = lexically_normalize_path(root);
            let root_protected = protected_path_component(&canonical_root)
                .or_else(|| protected_path_component(&normalized_root));
            let Ok(relative) = resolved_path
                .strip_prefix(&canonical_root)
                .or_else(|_| resolved_path.strip_prefix(&normalized_root))
            else {
                continue;
            };
            if let Some(component) = root_protected {
                return Some(component);
            }
            if let Some(component) = protected_path_component(relative) {
                return Some(component);
            }
        }
        None
    }

    fn resolve_path_or_fail_closed(&self, path: &Path, action: &str) -> Result<PathBuf> {
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        resolve_path_expanding_symlinks(&absolute_path).ok_or_else(|| {
            anyhow!(
                "Sandbox backend {} blocks {} because path symlinks cannot be safely resolved: {}",
                self.backend_name(),
                action,
                path.display()
            )
        })
    }

    fn validate_command_path_candidate(
        &self,
        token: &str,
        cwd: &Path,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<()> {
        if token.is_empty() || token.starts_with('-') {
            return Ok(());
        }

        if token.starts_with('~') {
            return Err(home_path_outside_host_mount_error(token));
        }

        if token.contains("://") {
            return Ok(());
        }

        if looks_like_path_token(token) || looks_like_bare_protected_subpath_token(token) {
            let candidate = if Path::new(token).is_absolute() {
                PathBuf::from(token)
            } else {
                cwd.join(token)
            };
            if candidate.is_absolute() && is_allowed_absolute_command_path(&candidate) {
                return Ok(());
            }
            let validation_path = candidate;
            let read_only_command =
                matches!(capability, Some(alan_agent_protocol::ToolCapability::Read));
            let os_projected_script = self.active_backend().is_os_enforced()
                && self.is_in_package_script_roots(&validation_path);
            let path_is_authorized = if read_only_command || os_projected_script {
                self.is_readable(&validation_path)
            } else {
                self.is_writable(&validation_path)
            };
            if !path_is_authorized {
                return Err(anyhow!(
                    "Command references path outside host_mount: {}",
                    token
                ));
            }
            self.ensure_path_not_protected(&validation_path, "process path reference")?;
            if read_only_command {
                self.ensure_path_not_read_denied(&validation_path, "process path reference")?;
            } else {
                self.ensure_path_not_multiply_linked(&validation_path, "process path reference")?;
            }
            if !self.active_backend().is_os_enforced() {
                self.ensure_path_not_layer2_secret(&validation_path, "process path reference")?;
            }
        } else if !self.active_backend().is_os_enforced() {
            let candidate = cwd.join(token);
            if super::SandboxSpec::is_layer2_secret_filename(token)
                || std::fs::symlink_metadata(&candidate).is_ok()
            {
                self.ensure_path_not_read_denied(&candidate, "process path reference")?;
                self.ensure_path_not_layer2_secret(&candidate, "process path reference")?;
            }
        }

        Ok(())
    }

    pub(super) fn validate_redirection_target(
        &self,
        token: &str,
        cwd: &Path,
        _operator: &str,
    ) -> Result<()> {
        if token.is_empty() {
            return Err(anyhow!("Command ends with an incomplete redirection"));
        }

        if token.starts_with('~') {
            return Err(home_path_outside_host_mount_error(token));
        }

        let candidate = if Path::new(token).is_absolute() {
            PathBuf::from(token)
        } else {
            cwd.join(token)
        };
        if candidate.is_absolute() && is_allowed_absolute_command_path(&candidate) {
            return Ok(());
        }
        let validation_path = candidate;
        if !self.is_writable(&validation_path) {
            return Err(anyhow!(
                "Command references path outside host_mount: {}",
                token
            ));
        }
        self.ensure_path_not_protected(&validation_path, "process path reference")?;
        self.ensure_path_not_multiply_linked(&validation_path, "process path reference")?;
        self.ensure_path_not_read_denied(&validation_path, "process path reference")?;
        if !self.active_backend().is_os_enforced() {
            self.ensure_path_not_layer2_secret(&validation_path, "process path reference")?;
        }
        Ok(())
    }

    fn validate_absolute_path_literals(
        &self,
        tokens: &[(&ShellToken, TokenPathRole)],
        cwd: &Path,
        mode: PathCheckMode,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<()> {
        let protected_only = matches!(mode, PathCheckMode::ProtectedOnly);
        for &(token, role) in tokens {
            if matches!(role, TokenPathRole::Data | TokenPathRole::SystemExecutable)
                || (protected_only && role == TokenPathRole::InlineCode)
            {
                continue;
            }
            let capability = role.capability(capability, self.os_sandbox_or_explicit_trust());
            let path_literals = if let TokenPathRole::ExecutableData(offset) = role {
                match command_interpreters::awk_getline_file_paths(&token.decoded[offset..]) {
                    Some(getline_paths) => {
                        for path in getline_paths {
                            self.validate_command_path_candidate(&path, cwd, capability)?;
                        }
                    }
                    None if !protected_only => {
                        return Err(anyhow!(
                            "Sandbox backend {} rejects AWK getline file paths unless they are simple unescaped string literals; other paths cannot be validated against host_mount",
                            self.backend_name()
                        ));
                    }
                    None => {}
                }
                Vec::new()
            } else {
                absolute_path_literal_candidates(&token.decoded)
            };
            for candidates in path_literals {
                let literal = candidates
                    .iter()
                    .find(|candidate| {
                        self.absolute_path_literal_is_allowed_or_in_host_mount(
                            candidate, capability,
                        )
                    })
                    .unwrap_or_else(|| &candidates[0]);
                self.validate_absolute_path_literal(literal, capability)?;
            }
        }
        Ok(())
    }

    fn absolute_path_literal_is_allowed_or_in_host_mount(
        &self,
        literal: &str,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> bool {
        let literal_path = Path::new(literal);
        if is_allowed_absolute_command_path(literal_path) {
            return true;
        }
        if matches!(capability, Some(alan_agent_protocol::ToolCapability::Read))
            || (self.active_backend().is_os_enforced()
                && self.is_in_package_script_roots(literal_path))
        {
            self.is_readable(literal_path)
        } else {
            self.is_writable(literal_path)
        }
    }

    fn validate_absolute_path_literal(
        &self,
        literal: &str,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<()> {
        let literal_path = Path::new(literal);
        if !literal_path.is_absolute() || is_allowed_absolute_command_path(literal_path) {
            return Ok(());
        }
        let read_only_command =
            matches!(capability, Some(alan_agent_protocol::ToolCapability::Read));
        let os_projected_script =
            self.active_backend().is_os_enforced() && self.is_in_package_script_roots(literal_path);
        let path_is_authorized = if read_only_command || os_projected_script {
            self.is_readable(literal_path)
        } else {
            self.is_writable(literal_path)
        };
        if !path_is_authorized {
            return Err(anyhow!(
                "Command contains absolute path outside host_mount: {}",
                literal
            ));
        }
        self.ensure_path_not_protected(literal_path, "process path reference")?;
        if read_only_command {
            self.ensure_path_not_read_denied(literal_path, "process path reference")?;
        }
        if !self.active_backend().is_os_enforced() {
            self.ensure_path_not_layer2_secret(literal_path, "process path reference")?;
        }
        Ok(())
    }
}

/// Reject `~`/`$HOME` command paths with actionable remediation guidance.
fn home_path_outside_host_mount_error(token: &str) -> anyhow::Error {
    anyhow!(
        "Command references HOME paths outside host_mount: {}. Use repo-relative paths inside the mounted project, or request an explicit read-only Host Mount grant for external caches/stores (such as pnpm/npm stores) instead of `~/` or `$HOME`.",
        token
    )
}

pub(super) fn validate_bash_command_shape(cmd: &str) -> Result<()> {
    let normalized = normalize_shell_line_continuations(cmd);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Command cannot be empty"));
    }

    let commands = shell_commands(trimmed)?;
    validate_direct_command_shapes(&commands, Sandbox::backend_name_static())?;
    validate_nested_command_evaluators(&commands, Sandbox::backend_name_static())?;
    validate_shell_features(trimmed, Sandbox::backend_name_static())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::secret_rules::{fs_op_count, reset_fs_op_count};
    use super::super::{NetworkPosture, SandboxSpec};
    use super::*;
    use crate::tools::SandboxBackendKind;

    fn read_deny_sandbox(
        host_root: &Path,
        read_denylist: Vec<PathBuf>,
        staged_workspace_roots: Vec<PathBuf>,
    ) -> Sandbox {
        let spec = SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![host_root.to_path_buf()],
            writable_roots: vec![host_root.to_path_buf()],
            read_denylist,
            network: NetworkPosture::Deny,
        };
        Sandbox::from_spec_with_backend(spec, SandboxBackendKind::Seatbelt)
            .with_staged_workspace_roots(staged_workspace_roots)
    }

    #[test]
    fn read_deny_check_preserves_symlink_missing_and_staged_exemption() {
        let host = tempfile::TempDir::new().unwrap();
        let deny_base = tempfile::TempDir::new().unwrap();
        let workspace = deny_base.path().join("ws");
        let candidate = workspace.join("file.txt");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(&candidate, "x").unwrap();
        let denied = deny_base.path().join("other").join("secret.txt");
        std::fs::create_dir_all(denied.parent().unwrap()).unwrap();
        std::fs::write(&denied, "x").unwrap();

        let sandbox = read_deny_sandbox(
            host.path(),
            vec![deny_base.path().to_path_buf(), workspace.clone()],
            vec![workspace],
        );

        // Staged workspace under a deny ancestor stays exempt.
        sandbox
            .ensure_path_not_read_denied(&candidate, "test")
            .expect("staged workspace candidate should be exempt");

        // Sibling under the deny ancestor is still blocked.
        assert!(
            sandbox
                .ensure_path_not_read_denied(&denied, "test")
                .is_err()
        );

        // Missing trailing suffix under the deny ancestor is still blocked.
        let missing = deny_base.path().join("other").join("missing.txt");
        assert!(
            sandbox
                .ensure_path_not_read_denied(&missing, "test")
                .is_err()
        );

        // A symlink resolving into the deny ancestor is blocked.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_to_denied = host.path().join("link_to_denied");
            symlink(&denied, &link_to_denied).unwrap();
            assert!(
                sandbox
                    .ensure_path_not_read_denied(&link_to_denied, "test")
                    .is_err()
            );

            // A symlink resolving into the staged workspace stays exempt.
            let link_to_workspace = host.path().join("link_to_workspace");
            symlink(&candidate, &link_to_workspace).unwrap();
            sandbox
                .ensure_path_not_read_denied(&link_to_workspace, "test")
                .expect("symlink into staged workspace should be exempt");
        }

        // Path outside every deny entry is allowed.
        let allowed = host.path().join("allowed.txt");
        sandbox
            .ensure_path_not_read_denied(&allowed, "test")
            .expect("path outside denylist should be allowed");
    }

    #[test]
    fn read_deny_check_reuses_common_ancestor_work_for_unrelated_denies() {
        let host = tempfile::TempDir::new().unwrap();
        let deny_base = tempfile::TempDir::new().unwrap();
        let allowed_dir = deny_base.path().join("allowed");
        std::fs::create_dir_all(&allowed_dir).unwrap();
        let candidate = allowed_dir.join("file.txt");
        std::fs::write(&candidate, "x").unwrap();

        let deny_entries: Vec<PathBuf> = (0..32)
            .map(|i| deny_base.path().join(format!("deny{i}")))
            .collect();

        // Baseline: one deny entry.
        let one = read_deny_sandbox(host.path(), vec![deny_entries[0].clone()], Vec::new());
        reset_fs_op_count();
        one.ensure_path_not_read_denied(&candidate, "test")
            .expect("ordinary file outside denylist should be allowed");
        let baseline = fs_op_count();

        // Many unrelated deny entries sharing the common ancestor `deny_base`.
        let many = read_deny_sandbox(host.path(), deny_entries.clone(), Vec::new());
        reset_fs_op_count();
        many.ensure_path_not_read_denied(&candidate, "test")
            .expect("ordinary file outside denylist should be allowed");
        let many_ops = fs_op_count();

        // Each additional deny entry only resolves its own tail (metadata +
        // failed canonicalize), not the shared ancestor chain again.
        assert!(
            many_ops <= baseline + 3 * (deny_entries.len() - 1),
            "expected shared-ancestor work: baseline={baseline}, many={many_ops}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_deny_check_observes_live_symlink_retarget_between_checks() {
        use std::os::unix::fs::symlink;

        let host = tempfile::TempDir::new().unwrap();
        let base = tempfile::TempDir::new().unwrap();
        let allowed_dir = base.path().join("allowed");
        let denied_dir = base.path().join("denied");
        std::fs::create_dir_all(&allowed_dir).unwrap();
        std::fs::create_dir_all(&denied_dir).unwrap();
        let candidate = denied_dir.join("file.txt");
        std::fs::write(&candidate, "x").unwrap();

        // The deny entry itself is a symlink whose target changes between
        // checks; a per-check cache must not leak the old target forward.
        let deny_link = base.path().join("deny_link");
        symlink(&allowed_dir, &deny_link).unwrap();
        let sandbox = read_deny_sandbox(host.path(), vec![deny_link.clone()], Vec::new());

        sandbox
            .ensure_path_not_read_denied(&candidate, "test")
            .expect("deny link pointing elsewhere should allow candidate");

        std::fs::remove_file(&deny_link).unwrap();
        symlink(&denied_dir, &deny_link).unwrap();
        assert!(
            sandbox
                .ensure_path_not_read_denied(&candidate, "test")
                .is_err(),
            "retargeted deny link into candidate ancestor must block"
        );

        std::fs::remove_file(&deny_link).unwrap();
        symlink(&allowed_dir, &deny_link).unwrap();
        sandbox
            .ensure_path_not_read_denied(&candidate, "test")
            .expect("deny link retargeted away should allow candidate again");
    }

    #[test]
    fn home_path_rejection_keeps_prefix_and_adds_actionable_guidance() {
        let temp = tempfile::TempDir::new().unwrap();
        let sandbox =
            Sandbox::with_backend(temp.path().to_path_buf(), SandboxBackendKind::Seatbelt);
        let err = sandbox
            .validate_command_paths(
                "pnpm install --store-dir ~/.pnpm-store",
                temp.path(),
                PathCheckMode::Full,
                Some(alan_agent_protocol::ToolCapability::Write),
            )
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("Command references HOME paths outside host_mount: ~/.pnpm-store"),
            "{err}"
        );
        assert!(err.contains("repo-relative paths"), "{err}");
        assert!(err.contains("read-only Host Mount grant"), "{err}");
        assert!(err.contains("pnpm/npm stores"), "{err}");
    }
}
