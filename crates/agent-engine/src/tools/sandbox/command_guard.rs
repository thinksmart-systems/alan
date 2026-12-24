use super::command_interpreters;
use super::command_wrappers::{
    lenient_shell_wrapper_inline_script, shell_wrapper_inline_script,
    validate_direct_command_shapes, validate_nested_command_evaluators,
};
use super::path_literals::{
    TokenPathRole, absolute_path_literal_candidates, is_allowed_absolute_command_path,
    is_file_redirection_operator, lexically_normalize_path,
    looks_like_bare_protected_subpath_token, looks_like_path_token, path_like_subtokens,
    token_path_role,
};
use super::path_safety::{existing_regular_file_has_multiple_links, protected_path_component};
use super::shell_syntax::{
    ShellToken, normalize_shell_line_continuations, shell_commands, shell_tokens_with_spans,
    validate_shell_features,
};
use super::{PathCheckMode, Sandbox};
use anyhow::{Result, anyhow};
use std::ffi::OsString;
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

        let mut redirection_operator: Option<&str> = None;
        for token in &tokens {
            let role = token_path_role(trimmed, token);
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

        self.validate_absolute_path_literals(trimmed, &tokens, cwd, mode, capability)?;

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
        if let Some(component) = self.protected_subpath_component(path) {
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
        let resolved = self.normalized_path(path);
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
        let resolved_path = self.resolved_path_with_existing_parents(path);
        let lexical_path = lexically_normalize_path(&if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        });
        for deny_path in &self.spec.read_denylist {
            let wildcard = super::is_cargo_credentials_deny_path(deny_path);
            let deny_variants = super::comparable_path_variants(deny_path);
            let matched = deny_variants.iter().any(|deny| {
                super::path_matches_read_deny_entry(&resolved_path, deny, wildcard)
                    || super::path_matches_read_deny_entry(&lexical_path, deny, wildcard)
            });
            if matched
                && !self.staged_workspace_exempts_ancestor(&resolved_path, &deny_variants, wildcard)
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
    ) -> bool {
        self.staged_workspace_roots
            .iter()
            .chain(&self.package_script_roots)
            .any(|workspace_root| {
                let ws_variants = super::comparable_path_variants(workspace_root);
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

    fn protected_subpath_component(&self, path: &Path) -> Option<&'static str> {
        let resolved_path = self.resolved_path_with_existing_parents(path);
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

    pub(super) fn normalized_path(&self, path: &Path) -> PathBuf {
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        if absolute_path.exists() {
            self.canonicalize(&absolute_path)
                .unwrap_or_else(|_| lexically_normalize_path(&absolute_path))
        } else {
            lexically_normalize_path(&absolute_path)
        }
    }

    pub(super) fn resolved_path_with_existing_parents(&self, path: &Path) -> PathBuf {
        let absolute_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.primary_host_root().join(path)
        };
        if absolute_path.exists() {
            return self.normalized_path(&absolute_path);
        }

        let normalized = lexically_normalize_path(&absolute_path);
        let mut current = absolute_path.as_path();
        let mut suffix = Vec::<OsString>::new();
        while !current.exists() {
            let Some(name) = current.file_name() else {
                return self.resolved_path_with_existing_parents(&normalized);
            };
            suffix.push(name.to_os_string());
            let Some(parent) = current.parent() else {
                return lexically_normalize_path(&absolute_path);
            };
            current = parent;
        }

        let mut resolved = self
            .canonicalize(current)
            .unwrap_or_else(|_| lexically_normalize_path(current));
        for component in suffix.iter().rev() {
            resolved.push(component);
        }
        resolved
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
        operator: &str,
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
        if matches!(operator, "<" | "<>") {
            self.ensure_path_not_read_denied(&validation_path, "process path reference")?;
            if !self.active_backend().is_os_enforced() {
                self.ensure_path_not_layer2_secret(&validation_path, "process path reference")?;
            }
        }
        Ok(())
    }

    fn validate_absolute_path_literals(
        &self,
        command: &str,
        tokens: &[ShellToken],
        cwd: &Path,
        mode: PathCheckMode,
        capability: Option<alan_agent_protocol::ToolCapability>,
    ) -> Result<()> {
        let protected_only = matches!(mode, PathCheckMode::ProtectedOnly);
        for token in tokens {
            let role = token_path_role(command, token);
            if role == TokenPathRole::Data || (protected_only && role == TokenPathRole::InlineCode)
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
    use super::*;
    use crate::tools::SandboxBackendKind;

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
