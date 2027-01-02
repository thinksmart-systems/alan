//! Shared OS-confined command construction for shell invocations and packaged binaries.

use super::super::sandbox_backend::SandboxBackendKind;
use super::Sandbox;
use anyhow::{Result, anyhow};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const SANDBOX_PROFILE_BUILD_WARN_MS: u64 = 200;
static SANDBOX_PROFILE_BUILD_SLOW_TOTAL: AtomicU64 = AtomicU64::new(0);
static SANDBOX_PROFILE_BUILD_LAST_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy)]
pub(super) enum ConfinedNetworkMode {
    Deny,
    AllowAll,
    LoopbackProxyPort(u16),
    LocalUnixOnly,
}

impl Sandbox {
    /// Total confined sandbox profile builds that exceeded the 200 ms latency threshold.
    pub fn sandbox_profile_build_slow_total() -> u64 {
        SANDBOX_PROFILE_BUILD_SLOW_TOTAL.load(Ordering::Relaxed)
    }

    /// Elapsed duration in milliseconds of the most recent confined sandbox profile build.
    pub fn sandbox_profile_build_last_ms() -> u64 {
        SANDBOX_PROFILE_BUILD_LAST_MS.load(Ordering::Relaxed)
    }

    /// Build a confined command for launching a direct non-shell executable
    /// (such as a Quartermaster `tool` package binary or `mcp` stdio server).
    pub fn build_confined_program_command(
        &self,
        program: &Path,
        args: &[String],
        cwd: &Path,
        allow_network: bool,
    ) -> Result<tokio::process::Command> {
        let os_args = args.iter().map(OsString::from).collect::<Vec<_>>();
        let network_mode = if allow_network {
            ConfinedNetworkMode::AllowAll
        } else {
            ConfinedNetworkMode::Deny
        };
        self.build_confined_argv_with_network(
            program,
            &os_args,
            cwd,
            network_mode,
            self.active_backend(),
        )
    }

    /// Build a confined command whose outbound network is pinned to a Host-owned loopback proxy.
    pub fn build_confined_program_command_with_proxy(
        &self,
        program: &Path,
        args: &[String],
        cwd: &Path,
        proxy_port: u16,
    ) -> Result<tokio::process::Command> {
        let os_args = args.iter().map(OsString::from).collect::<Vec<_>>();
        self.build_confined_argv_with_network(
            program,
            &os_args,
            cwd,
            ConfinedNetworkMode::LoopbackProxyPort(proxy_port),
            self.active_backend(),
        )
    }

    /// Build a confined command with network denied except local AF_UNIX sockets
    /// (used for local Unix-socket File-Server Services under macOS Seatbelt).
    pub fn build_confined_unix_socket_program_command(
        &self,
        program: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<tokio::process::Command> {
        let os_args = args.iter().map(OsString::from).collect::<Vec<_>>();
        self.build_confined_argv_with_network(
            program,
            &os_args,
            cwd,
            ConfinedNetworkMode::LocalUnixOnly,
            self.active_backend(),
        )
    }

    pub(super) fn build_confined_argv(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        allow_network: bool,
        backend: SandboxBackendKind,
    ) -> Result<tokio::process::Command> {
        let network_mode = if allow_network {
            ConfinedNetworkMode::AllowAll
        } else {
            ConfinedNetworkMode::Deny
        };
        self.build_confined_argv_with_network(program, args, cwd, network_mode, backend)
    }

    #[allow(
        unsafe_code,
        reason = "Linux Landlock pre_exec hook applies ruleset in forked child before exec"
    )]
    fn build_confined_argv_with_network(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        network_mode: ConfinedNetworkMode,
        backend: SandboxBackendKind,
    ) -> Result<tokio::process::Command> {
        if self.trust_posture.is_unsandboxed_host_account() {
            let mut command = tokio::process::Command::new(program);
            command.args(args);
            command.current_dir(cwd);
            self.apply_package_script_env(&mut command);
            return Ok(command);
        }

        if !self.excluded_host_roots.is_empty()
            && !matches!(
                backend,
                SandboxBackendKind::Seatbelt | SandboxBackendKind::LinuxReifiedNamespace
            )
        {
            return Err(anyhow!(
                "This backend cannot isolate inactive Host Mount reads"
            ));
        }

        let profile_started = Instant::now();
        let mut command = match backend {
            SandboxBackendKind::Seatbelt => {
                let mut profile = match network_mode {
                    ConfinedNetworkMode::Deny => super::super::sandbox_backend::seatbelt_profile(
                        &self.spec.writable_roots,
                        &self.spec.read_denylist,
                        false,
                    ),
                    ConfinedNetworkMode::AllowAll => {
                        super::super::sandbox_backend::seatbelt_profile(
                            &self.spec.writable_roots,
                            &self.spec.read_denylist,
                            true,
                        )
                    }
                    ConfinedNetworkMode::LoopbackProxyPort(proxy_port) => {
                        super::super::sandbox_backend::seatbelt_profile_for_loopback_proxy(
                            &self.spec.writable_roots,
                            &self.spec.read_denylist,
                            proxy_port,
                        )
                    }
                    ConfinedNetworkMode::LocalUnixOnly => {
                        // Seatbelt `(deny network*)` rejects AF_UNIX bind/connect unless `(local unix)` is granted.
                        super::super::sandbox_backend::seatbelt_profile(
                            &self.spec.writable_roots,
                            &self.spec.read_denylist,
                            false,
                        )
                        .replacen(
                            "(deny network*)\n",
                            "(deny network*)\n(allow network-bind (local unix))\n(allow network-inbound (local unix))\n(allow network-outbound (local unix))\n",
                            1,
                        )
                    }
                };
                profile.push_str(
                    &super::super::sandbox_backend::seatbelt_staged_workspace_read_allows(
                        &self.staged_workspace_roots,
                    ),
                );
                profile.push_str(
                    &super::super::sandbox_backend::seatbelt_staged_workspace_read_allows(
                        &self.package_script_roots,
                    ),
                );
                let mut layer2_roots = self.spec.readable_roots.clone();
                layer2_roots.extend(self.spec.writable_roots.iter().cloned());
                layer2_roots.extend(self.staged_workspace_roots.iter().cloned());
                let mut exempt_roots = self.staged_workspace_roots.clone();
                exempt_roots.extend(self.package_script_roots.iter().cloned());
                profile.push_str(
                    &super::super::sandbox_backend::seatbelt_layer2_secret_read_denies(
                        &layer2_roots,
                        &self.spec.read_denylist,
                        &self.spec.writable_roots,
                        &exempt_roots,
                    )
                    .map_err(|err| anyhow!("failed to build Seatbelt secret-guard rules: {err}"))?,
                );
                profile.push_str(&super::super::sandbox_backend::seatbelt_read_only(
                    &self.spec,
                ));
                profile.push_str(
                    &super::super::sandbox_backend::seatbelt_host_mount_exclusions(
                        &self.excluded_host_roots,
                        &self.spec.readable_roots,
                    ),
                );
                let mut command = tokio::process::Command::new("/usr/bin/sandbox-exec");
                command.arg("-p").arg(profile).arg(program).args(args);
                command
            }
            SandboxBackendKind::LinuxReifiedNamespace => {
                return Err(anyhow!(
                    "linux_reified_namespace backend is detectable but no runner is installed yet"
                ));
            }
            #[cfg(target_os = "linux")]
            SandboxBackendKind::Landlock => {
                use std::os::unix::process::CommandExt;
                let mut readable_roots = self.spec.readable_roots.clone();
                readable_roots.extend(self.staged_workspace_roots.iter().cloned());
                readable_roots.extend(self.package_script_roots.iter().cloned());
                let mut exempt_roots = self.staged_workspace_roots.clone();
                exempt_roots.extend(self.package_script_roots.iter().cloned());
                let plan = super::super::sandbox_backend::plan_landlock_fs(
                    &readable_roots,
                    &self.spec.writable_roots,
                    &self.spec.read_denylist,
                    &exempt_roots,
                )
                .map_err(|err| anyhow!("failed to build Landlock secret-guard plan: {err}"))?;
                use super::super::sandbox_backend::LandlockNetworkPolicy;
                let network_policy = match network_mode {
                    ConfinedNetworkMode::Deny | ConfinedNetworkMode::LocalUnixOnly => {
                        LandlockNetworkPolicy::DenyAll
                    }
                    ConfinedNetworkMode::LoopbackProxyPort(proxy_port) => {
                        LandlockNetworkPolicy::LoopbackProxyPort(proxy_port)
                    }
                    ConfinedNetworkMode::AllowAll => LandlockNetworkPolicy::AllowAll,
                };
                let mut command = std::process::Command::new(program);
                command.args(args);
                // SAFETY: pre_exec runs in the forked child before exec; it only
                // applies the precomputed Landlock ruleset (no shared-state mutation).
                unsafe {
                    command.pre_exec(move || {
                        super::super::sandbox_backend::apply_landlock_plan(&plan, network_policy)
                    });
                }
                tokio::process::Command::from(command)
            }
            _ => {
                let mut command = tokio::process::Command::new(program);
                command.args(args);
                command
            }
        };
        let sandbox_profile_build_ms =
            u64::try_from(profile_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        SANDBOX_PROFILE_BUILD_LAST_MS.store(sandbox_profile_build_ms, Ordering::Relaxed);
        tracing::debug!(
            target: "alan::sandbox::profile",
            backend = backend.name(),
            sandbox_profile_build_ms,
            "sandbox profile built"
        );
        if sandbox_profile_build_ms > SANDBOX_PROFILE_BUILD_WARN_MS {
            let slow_total = SANDBOX_PROFILE_BUILD_SLOW_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(
                target: "alan::sandbox::profile",
                sandbox_profile_build_ms,
                threshold_ms = SANDBOX_PROFILE_BUILD_WARN_MS,
                backend = ?backend,
                sandbox_profile_build_slow_total = slow_total,
                "sandbox profile build exceeded latency budget"
            );
        }
        command.current_dir(cwd);
        self.maybe_apply_gh_config_dir_override(&mut command, cwd, backend);
        self.maybe_apply_macos_xdg_config_home_override(&mut command, cwd, backend);
        self.maybe_sanitize_cargo_target_dir(&mut command, cwd, backend);
        self.apply_package_script_env(&mut command);
        Ok(command)
    }

    fn maybe_apply_gh_config_dir_override(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
    ) {
        self.apply_gh_config_dir_override_with_env(
            command,
            cwd,
            backend,
            GhEnvContext {
                gh_token: std::env::var_os("GH_TOKEN").as_deref(),
                github_token: std::env::var_os("GITHUB_TOKEN").as_deref(),
                gh_config_dir: std::env::var_os("GH_CONFIG_DIR").as_deref(),
                tmpdir: std::env::var_os("TMPDIR").as_deref(),
                home_dir: dirs::home_dir().as_deref(),
            },
        );
    }

    fn apply_gh_config_dir_override_with_env(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
        env: GhEnvContext<'_>,
    ) {
        if self.trust_posture.is_unsandboxed_host_account()
            || !matches!(
                backend,
                SandboxBackendKind::Seatbelt | SandboxBackendKind::Landlock
            )
        {
            return;
        }
        let has_explicit_token = env.gh_token.is_some_and(|val| !val.is_empty())
            || env.github_token.is_some_and(|val| !val.is_empty());
        if !has_explicit_token {
            return;
        }
        let Some(home) = env.home_dir else {
            return;
        };
        let default_gh_config = home.join(".config").join("gh");
        if !super::path_matches_read_denylist(&default_gh_config, &self.spec.read_denylist) {
            return;
        }
        if let Some(configured_dir) = env.gh_config_dir.filter(|val| !val.is_empty()) {
            let configured_path = Path::new(configured_dir);
            let resolved_path = if configured_path.is_absolute() {
                configured_path.to_path_buf()
            } else {
                cwd.join(configured_path)
            };
            if !super::path_matches_read_denylist(&resolved_path, &self.spec.read_denylist) {
                return;
            }
        }
        if let Some(empty_dir) =
            select_non_denied_nonexistent_gh_config_dir(env.tmpdir, &self.spec.read_denylist)
        {
            command.env("GH_CONFIG_DIR", empty_dir);
        }
    }

    fn maybe_apply_macos_xdg_config_home_override(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
    ) {
        self.apply_macos_xdg_config_home_override_with_env(
            command,
            cwd,
            backend,
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            dirs::home_dir().as_deref(),
        );
    }

    fn apply_macos_xdg_config_home_override_with_env(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
        xdg_config_home: Option<&OsStr>,
        home_dir: Option<&Path>,
    ) {
        if self.trust_posture.is_unsandboxed_host_account()
            || backend != SandboxBackendKind::Seatbelt
        {
            return;
        }
        let Some(home) = home_dir else {
            return;
        };
        // macOS tools such as pnpm default to ~/Library/Preferences when
        // XDG_CONFIG_HOME is unset, tripping the ~/Library Layer 1 Secret Guard
        // denial. Pointing XDG_CONFIG_HOME at ~/.config keeps ~/Library sealed
        // and preserves ~/.config/gh Secret Guard denials.
        let macos_prefs = home.join("Library").join("Preferences");
        if !super::path_matches_read_denylist(&macos_prefs, &self.spec.read_denylist) {
            return;
        }
        if let Some(configured) = xdg_config_home.filter(|val| !val.is_empty()) {
            let configured_path = Path::new(configured);
            let resolved = if configured_path.is_absolute() {
                configured_path.to_path_buf()
            } else {
                cwd.join(configured_path)
            };
            if !super::path_matches_read_denylist(&resolved, &self.spec.read_denylist) {
                return;
            }
        }
        let fallback = home.join(".config");
        if !super::path_matches_read_denylist(&fallback, &self.spec.read_denylist) {
            command.env("XDG_CONFIG_HOME", fallback);
        }
    }

    fn maybe_sanitize_cargo_target_dir(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
    ) {
        self.sanitize_cargo_target_dir_with_env(
            command,
            cwd,
            backend,
            std::env::var_os("CARGO_TARGET_DIR").as_deref(),
        );
    }

    pub(crate) fn sanitize_cargo_target_dir_with_env(
        &self,
        command: &mut tokio::process::Command,
        cwd: &Path,
        backend: SandboxBackendKind,
        cargo_target_dir: Option<&OsStr>,
    ) {
        if self.trust_posture.is_unsandboxed_host_account()
            || !matches!(
                backend,
                SandboxBackendKind::Seatbelt | SandboxBackendKind::Landlock
            )
        {
            return;
        }
        let has_configured_target =
            if let Some(raw) = cargo_target_dir.filter(|val| !val.is_empty()) {
                let target_path = Path::new(raw);
                let resolved = if target_path.is_absolute() {
                    super::lexically_normalize_path(target_path)
                } else {
                    super::lexically_normalize_path(&cwd.join(target_path))
                };
                if self.is_writable(&resolved) {
                    return;
                }
                true
            } else {
                if !self.is_in_mounted_cargo_workspace(cwd) {
                    return;
                }
                false
            };

        if self.is_writable(cwd) {
            command.env("CARGO_TARGET_DIR", cwd.join("target"));
        } else if let Some(writable_root) = self.spec.writable_roots.first() {
            command.env("CARGO_TARGET_DIR", writable_root.join("target"));
        } else if has_configured_target {
            command.env_remove("CARGO_TARGET_DIR");
        }
    }

    fn is_in_mounted_cargo_workspace(&self, cwd: &Path) -> bool {
        let normalized_cwd = super::lexically_normalize_path(cwd);
        for ancestor in normalized_cwd.ancestors() {
            if !self.is_readable(ancestor) && !self.is_writable(ancestor) {
                break;
            }
            if ancestor.join("Cargo.toml").is_file() {
                return true;
            }
        }
        false
    }

    pub(super) fn apply_package_script_env(&self, command: &mut tokio::process::Command) {
        if self.package_script_roots.is_empty() {
            return;
        }
        // Append active package `scripts/` directories to PATH so system binaries always take
        // precedence while executable package helpers can be invoked directly by filename.
        let mut path_entries: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();
        for root in &self.package_script_roots {
            if !path_entries.iter().any(|existing| existing == root) {
                path_entries.push(root.clone());
            }
        }
        if let Ok(joined) = std::env::join_paths(&path_entries) {
            command.env("PATH", joined);
        }
        if let Ok(joined) = std::env::join_paths(&self.package_script_roots) {
            command.env("ALAN_PACKAGE_SCRIPTS", joined);
        }
    }
}

struct GhEnvContext<'a> {
    gh_token: Option<&'a OsStr>,
    github_token: Option<&'a OsStr>,
    gh_config_dir: Option<&'a OsStr>,
    tmpdir: Option<&'a OsStr>,
    home_dir: Option<&'a Path>,
}

fn select_non_denied_nonexistent_gh_config_dir(
    tmpdir: Option<&OsStr>,
    read_denylist: &[PathBuf],
) -> Option<PathBuf> {
    let bases = tmpdir
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain(std::iter::once(PathBuf::from("/tmp")));
    let pid_leaf = format!("alan-sandbox-gh-config-empty-{}", std::process::id());
    for base in bases {
        for leaf in ["alan-sandbox-gh-config-empty", pid_leaf.as_str()] {
            let candidate = base.join(leaf);
            if candidate.symlink_metadata().is_err()
                && !super::path_matches_read_denylist(&candidate, read_denylist)
            {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "program_command_tests.rs"]
mod tests;
