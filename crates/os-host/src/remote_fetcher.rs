//! OS-confined, network-only remote package Fetcher (ADR-0074 §4.3).
//!
//! Fetches signed Tap metadata and pinned package artifacts inside an OS sandbox
//! (macOS Seatbelt / Linux Landlock) whose outbound network is restricted exclusively
//! to an ephemeral origin-pinned loopback proxy, with:
//! - zero Host filesystem reads (`$HOME`, `Host Store`, `System Store`, and sensitive
//!   credential directories denied),
//! - zero Host environment variables or credentials (`env_clear()`),
//! - strict byte, file-count, and wall-clock limits,
//! - zero install-time script execution (`zero postinstall`).

mod proxy;

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use alan_agent_engine::tools::{
    NetworkPosture, ReifiedMountAccess, Sandbox, SandboxHostMount, SandboxSpec,
};
use alan_service_manager::{
    PackageSnapshot, PackageSnapshotEntry, RemoteFetchLimits, RemoteFetcher,
};
use anyhow::{Context, Result, bail, ensure};
use tempfile::TempDir;

use self::proxy::{OriginPinnedProxy, PinnedOrigin};

const DEFAULT_CURL_BIN: &str = "/usr/bin/curl";
const DEFAULT_GIT_BIN: &str = "/usr/bin/git";
const SAFE_SYSTEM_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Strict byte, file-count, and wall-clock limits enforced during a confined fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfinedFetchLimits {
    pub max_bytes: usize,
    pub max_files: usize,
    pub timeout_secs: u64,
}

impl Default for ConfinedFetchLimits {
    fn default() -> Self {
        Self {
            max_bytes: 32 * 1024 * 1024,
            max_files: 1_024,
            timeout_secs: 30,
        }
    }
}

/// Host-owned isolated network-only Fetcher for signed Quartermaster Taps and artifacts.
#[derive(Clone, Debug)]
pub struct ConfinedRemoteFetcher {
    curl_bin: PathBuf,
    git_bin: PathBuf,
    extra_denied_read_paths: Vec<PathBuf>,
}

impl Default for ConfinedRemoteFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfinedRemoteFetcher {
    /// Create a confined remote fetcher using standard system `/usr/bin/curl` and `/usr/bin/git`.
    pub fn new() -> Self {
        Self {
            curl_bin: resolve_system_binary("curl", DEFAULT_CURL_BIN),
            git_bin: resolve_system_binary("git", DEFAULT_GIT_BIN),
            extra_denied_read_paths: Vec::new(),
        }
    }

    /// Add explicit Host paths (such as isolated `Host Store` / `System Store` directories)
    /// that the confined Fetcher subprocess must be denied from reading.
    pub fn with_denied_read_paths(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.extra_denied_read_paths.extend(paths);
        self
    }

    /// Fetch raw bytes from `url` strictly pinned to `allowed_origin` inside OS confinement.
    pub fn fetch_bytes_confined(
        &self,
        url: &str,
        allowed_origin: &str,
        limits: &ConfinedFetchLimits,
    ) -> Result<Vec<u8>> {
        validate_limits(limits)?;
        let origin = PinnedOrigin::parse(allowed_origin)?;
        let parsed_url = origin.validate_target_url(url)?;
        let timeout = Duration::from_secs(limits.timeout_secs);

        let staging = create_isolated_staging_dir()?;
        let out_file = staging.path().join("payload.bin");
        let allowed_proto = format!("={}", origin.scheme);
        let proxy = OriginPinnedProxy::start(origin, limits.max_bytes, timeout)?;

        let proxy_url = format!("http://127.0.0.1:{}", proxy.port());
        let args = vec![
            "--fail".to_string(),
            "--silent".to_string(),
            "--show-error".to_string(),
            "--proto".to_string(),
            allowed_proto,
            "--max-redirs".to_string(),
            "0".to_string(),
            "--no-netrc".to_string(),
            "--proxy".to_string(),
            proxy_url,
            "--noproxy".to_string(),
            String::new(),
            "--max-filesize".to_string(),
            limits.max_bytes.to_string(),
            "--max-time".to_string(),
            limits.timeout_secs.to_string(),
            "--output".to_string(),
            out_file.to_string_lossy().into_owned(),
            "--".to_string(),
            parsed_url.as_str().to_string(),
        ];

        let output = self.run_confined_subprocess(
            &self.curl_bin,
            &args,
            staging.path(),
            proxy.port(),
            timeout,
        )?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            bail!(
                "confined fetcher failed for `{}` (exit {:?}): {}",
                parsed_url.as_str(),
                output.status.code(),
                if stderr.is_empty() {
                    "network or origin policy error"
                } else {
                    stderr.as_str()
                }
            );
        }

        read_bounded_file(&out_file, limits.max_bytes)
    }

    /// Fetch an immutable [`PackageSnapshot`] from `artifact_url` strictly pinned to
    /// `allowed_origin`, executing zero package scripts (`zero postinstall`).
    ///
    /// Supports both:
    /// - pinned-commit Git repositories (`expected_commit.is_some()` or `.git` URL suffix),
    ///   stripping `.git/`, rejecting symlinks, and disabling all Git hooks/submodules/file protocols;
    /// - signed HTTPS JSON [`PackageSnapshot`] bundles.
    pub fn fetch_package_snapshot_confined(
        &self,
        artifact_url: &str,
        allowed_origin: &str,
        expected_commit: Option<&str>,
        limits: &ConfinedFetchLimits,
    ) -> Result<PackageSnapshot> {
        validate_limits(limits)?;
        let origin = PinnedOrigin::parse(allowed_origin)?;
        let parsed_url = origin.validate_target_url(artifact_url)?;

        if parsed_url.path().ends_with(".json") {
            if let Some(raw_commit) = expected_commit {
                let _ = validate_git_commit_hex(raw_commit)?;
            }
            let raw = self.fetch_bytes_confined(parsed_url.as_str(), allowed_origin, limits)?;
            let snapshot: PackageSnapshot = serde_json::from_slice(&raw).with_context(|| {
                format!(
                    "parse JSON PackageSnapshot artifact from `{}`",
                    parsed_url.as_str()
                )
            })?;
            validate_snapshot_bounds(&snapshot, limits)?;
            Ok(snapshot)
        } else if expected_commit.is_some() || parsed_url.path().ends_with(".git") {
            self.fetch_git_snapshot_confined(&parsed_url, origin, expected_commit, limits)
        } else {
            let raw = self.fetch_bytes_confined(parsed_url.as_str(), allowed_origin, limits)?;
            let snapshot: PackageSnapshot = serde_json::from_slice(&raw).with_context(|| {
                format!(
                    "parse JSON PackageSnapshot artifact from `{}`",
                    parsed_url.as_str()
                )
            })?;
            validate_snapshot_bounds(&snapshot, limits)?;
            Ok(snapshot)
        }
    }

    fn fetch_git_snapshot_confined(
        &self,
        parsed_url: &url::Url,
        origin: PinnedOrigin,
        expected_commit: Option<&str>,
        limits: &ConfinedFetchLimits,
    ) -> Result<PackageSnapshot> {
        let pinned_commit = match expected_commit {
            Some(raw) => Some(validate_git_commit_hex(raw)?),
            None => None,
        };
        let timeout = Duration::from_secs(limits.timeout_secs);
        let staging = create_isolated_staging_dir()?;
        let git_dir = staging.path().join("gitdir");
        let worktree_dir = staging.path().join("worktree");
        fs::create_dir_all(&git_dir).context("create isolated gitdir staging directory")?;
        fs::create_dir_all(&worktree_dir).context("create isolated worktree staging directory")?;

        let proxy = OriginPinnedProxy::start(origin, limits.max_bytes, timeout)?;
        let proxy_url = format!("http://127.0.0.1:{}", proxy.port());
        let git_dir_str = git_dir.to_string_lossy().into_owned();
        let worktree_str = worktree_dir.to_string_lossy().into_owned();

        // Step 1: Initialize an empty detached gitdir (with empty `--template=`, zero hooks, and no
        // `.git/` directory so OS sandbox `.git/hooks` / `.git/config` write protections stay intact).
        let init_args = hardened_git_args(
            &git_dir_str,
            &worktree_str,
            &proxy_url,
            &["init", "--quiet", "--template="],
        );
        let init_out = self.run_confined_subprocess(
            &self.git_bin,
            &init_args,
            staging.path(),
            proxy.port(),
            timeout,
        )?;
        ensure!(
            init_out.status.success(),
            "confined git init failed: {}",
            String::from_utf8_lossy(&init_out.stderr).trim()
        );

        // Step 2: Fetch from pinned origin over origin-bound proxy with hooks/submodules/file protocol disabled.
        let fetched = if let Some(commit) = pinned_commit.as_deref() {
            let shallow_args = hardened_git_args(
                &git_dir_str,
                &worktree_str,
                &proxy_url,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--depth=1",
                    "--",
                    parsed_url.as_str(),
                    commit,
                ],
            );
            let shallow_out = self.run_confined_subprocess(
                &self.git_bin,
                &shallow_args,
                staging.path(),
                proxy.port(),
                timeout,
            )?;
            if shallow_out.status.success() {
                shallow_out
            } else {
                let fallback_args = hardened_git_args(
                    &git_dir_str,
                    &worktree_str,
                    &proxy_url,
                    &[
                        "fetch",
                        "--no-tags",
                        "--no-recurse-submodules",
                        "--",
                        parsed_url.as_str(),
                    ],
                );
                self.run_confined_subprocess(
                    &self.git_bin,
                    &fallback_args,
                    staging.path(),
                    proxy.port(),
                    timeout,
                )?
            }
        } else {
            let fetch_args = hardened_git_args(
                &git_dir_str,
                &worktree_str,
                &proxy_url,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--depth=1",
                    "--",
                    parsed_url.as_str(),
                    "HEAD",
                ],
            );
            self.run_confined_subprocess(
                &self.git_bin,
                &fetch_args,
                staging.path(),
                proxy.port(),
                timeout,
            )?
        };
        ensure!(
            fetched.status.success(),
            "confined git fetch failed for `{}`: {}",
            parsed_url.as_str(),
            String::from_utf8_lossy(&fetched.stderr).trim()
        );

        // Step 3: Detached checkout with hooks/fsmonitor/symlinks/submodules disabled.
        let checkout_target = pinned_commit.as_deref().unwrap_or("FETCH_HEAD");
        let checkout_args = hardened_git_args(
            &git_dir_str,
            &worktree_str,
            &proxy_url,
            &["checkout", "--detach", "--quiet", checkout_target],
        );
        let checkout_out = self.run_confined_subprocess(
            &self.git_bin,
            &checkout_args,
            staging.path(),
            proxy.port(),
            timeout,
        )?;
        ensure!(
            checkout_out.status.success(),
            "confined git checkout `{checkout_target}` failed: {}",
            String::from_utf8_lossy(&checkout_out.stderr).trim()
        );

        // Step 4: Verify checked-out HEAD matches pinned commit exactly.
        if let Some(expected) = pinned_commit.as_deref() {
            let rev_args = hardened_git_args(
                &git_dir_str,
                &worktree_str,
                &proxy_url,
                &["rev-parse", "--verify", "HEAD"],
            );
            let rev_out = self.run_confined_subprocess(
                &self.git_bin,
                &rev_args,
                staging.path(),
                proxy.port(),
                timeout,
            )?;
            ensure!(
                rev_out.status.success(),
                "confined git rev-parse HEAD failed: {}",
                String::from_utf8_lossy(&rev_out.stderr).trim()
            );
            let actual = String::from_utf8_lossy(&rev_out.stdout)
                .trim()
                .to_ascii_lowercase();
            ensure!(
                actual == expected || actual.starts_with(expected),
                "checked out git commit `{actual}` does not match pinned commit `{expected}`"
            );
        }

        // Step 5: Strip any `.git` metadata defensively and collect immutable regular files without executing anything.
        let dot_git = worktree_dir.join(".git");
        if dot_git.exists() {
            fs::remove_dir_all(&dot_git).context("strip .git directory from fetched snapshot")?;
        }
        let source_name = derive_source_name(parsed_url);
        collect_snapshot_from_dir(&worktree_dir, source_name, limits)
    }

    fn build_sandbox(&self, staging_root: &Path) -> Sandbox {
        let canonical_staging = dunce::canonicalize(staging_root)
            .unwrap_or_else(|_| dunce::simplified(staging_root).to_path_buf());
        let mut read_denylist = SandboxSpec::default_sensitive_read_denylist();

        if let Some(home) = dirs::home_dir() {
            let canonical_home = dunce::canonicalize(&home).unwrap_or(home);
            if !canonical_staging.starts_with(&canonical_home) {
                read_denylist.push(canonical_home);
            }
        }
        if let Some(data_dir) = dirs::data_dir() {
            let alan_data = data_dir.join("Alan");
            if !canonical_staging.starts_with(&alan_data) {
                read_denylist.push(alan_data);
            }
        }
        for path in &self.extra_denied_read_paths {
            let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.clone());
            if !canonical_staging.starts_with(&canonical) {
                read_denylist.push(canonical);
            }
        }

        let spec = SandboxSpec {
            host_mounts: vec![SandboxHostMount {
                namespace_path: PathBuf::from("/staging"),
                host_path: canonical_staging.clone(),
                access: ReifiedMountAccess::ReadWrite,
            }],
            readable_roots: vec![canonical_staging.clone()],
            writable_roots: vec![canonical_staging],
            read_denylist,
            network: NetworkPosture::Deny,
        };
        Sandbox::from_spec(spec)
    }

    pub(crate) fn run_confined_subprocess(
        &self,
        program: &Path,
        args: &[String],
        staging_root: &Path,
        proxy_port: u16,
        timeout: Duration,
    ) -> Result<std::process::Output> {
        let empty_home = staging_root.join("empty_home");
        let staging_tmp = staging_root.join("tmp");
        fs::create_dir_all(&empty_home).context("create isolated empty HOME")?;
        fs::create_dir_all(&staging_tmp).context("create isolated TMPDIR")?;

        let sandbox = self.build_sandbox(staging_root);
        let mut cmd = sandbox
            .build_confined_program_command_with_proxy(program, args, staging_root, proxy_port)?
            .into_std();
        sanitize_fetcher_env(&mut cmd, &empty_home, &staging_tmp, proxy_port);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        run_command_with_timeout(cmd, timeout)
    }
}

fn sanitize_fetcher_env(cmd: &mut Command, empty_home: &Path, staging_tmp: &Path, proxy_port: u16) {
    let proxy_url = format!("http://127.0.0.1:{proxy_port}");
    cmd.env_clear()
        .env("PATH", SAFE_SYSTEM_PATH)
        .env("HOME", empty_home)
        .env("XDG_CONFIG_HOME", empty_home)
        .env("XDG_DATA_HOME", empty_home)
        .env("XDG_CACHE_HOME", staging_tmp)
        .env("TMPDIR", staging_tmp)
        .env("LC_ALL", "C")
        .env("CURL_HOME", empty_home)
        .env("HTTP_PROXY", &proxy_url)
        .env("HTTPS_PROXY", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("http_proxy", &proxy_url)
        .env("https_proxy", &proxy_url)
        .env("all_proxy", &proxy_url)
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS", "/usr/bin/false");
}

fn hardened_git_args(
    git_dir: &str,
    worktree_dir: &str,
    proxy_url: &str,
    subcommand: &[&str],
) -> Vec<String> {
    let mut args = vec![
        format!("--git-dir={git_dir}"),
        format!("--work-tree={worktree_dir}"),
        "-c".to_string(),
        "init.defaultBranch=main".to_string(),
        "-c".to_string(),
        "core.hooksPath=/dev/null".to_string(),
        "-c".to_string(),
        "core.fsmonitor=false".to_string(),
        "-c".to_string(),
        "core.symlinks=false".to_string(),
        "-c".to_string(),
        "protocol.file.allow=never".to_string(),
        "-c".to_string(),
        "protocol.ext.allow=never".to_string(),
        "-c".to_string(),
        "protocol.ssh.allow=never".to_string(),
        "-c".to_string(),
        "http.followRedirects=false".to_string(),
        "-c".to_string(),
        format!("http.proxy={proxy_url}"),
        "-c".to_string(),
        "submodule.recurse=false".to_string(),
        "-c".to_string(),
        "credential.helper=".to_string(),
    ];
    args.extend(subcommand.iter().map(|part| (*part).to_string()));
    args
}

fn run_command_with_timeout(mut cmd: Command, timeout: Duration) -> Result<std::process::Output> {
    let mut child = cmd.spawn().context("spawn confined fetcher subprocess")?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.take() {
            let _ = pipe.take(1024 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe.take() {
            let _ = pipe.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .context("poll confined fetcher subprocess")?
        {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            bail!("confined fetcher timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(15));
    };

    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn create_isolated_staging_dir() -> Result<TempDir> {
    let default_tmp = std::env::temp_dir();
    let inside_home = dirs::home_dir().is_some_and(|home| default_tmp.starts_with(&home));
    if inside_home {
        tempfile::Builder::new()
            .prefix("alan-fetcher-")
            .tempdir_in("/tmp")
            .context("create isolated staging directory in /tmp")
    } else {
        tempfile::Builder::new()
            .prefix("alan-fetcher-")
            .tempdir()
            .context("create isolated staging directory")
    }
}

fn resolve_system_binary(name: &str, fallback: &str) -> PathBuf {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(fallback)
}

fn validate_limits(limits: &ConfinedFetchLimits) -> Result<()> {
    ensure!(limits.max_bytes > 0, "fetch max_bytes must be > 0");
    ensure!(limits.max_files > 0, "fetch max_files must be > 0");
    ensure!(limits.timeout_secs > 0, "fetch timeout_secs must be > 0");
    Ok(())
}

fn validate_git_commit_hex(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        (7..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid pinned git commit `{trimmed}` (expected 7..=64 hex characters)"
    );
    Ok(trimmed.to_ascii_lowercase())
}

fn derive_source_name(url: &url::Url) -> String {
    url.path_segments()
        .and_then(|mut segments| segments.next_back())
        .map(|leaf| {
            leaf.trim_end_matches(".git")
                .trim_end_matches(".json")
                .trim()
        })
        .filter(|leaf| !leaf.is_empty())
        .unwrap_or("remote-package")
        .to_string()
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("inspect fetched file `{}`", path.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "fetched artifact `{}` is not a regular file",
        path.display()
    );
    let file =
        fs::File::open(path).with_context(|| format!("open fetched file `{}`", path.display()))?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut buf)
        .with_context(|| format!("read fetched file `{}`", path.display()))?;
    ensure!(
        buf.len() <= max_bytes,
        "fetched artifact exceeded max_bytes limit ({max_bytes} bytes)"
    );
    Ok(buf)
}

fn validate_relative_snapshot_path(rel: &str) -> Result<()> {
    ensure!(!rel.is_empty(), "snapshot entry path must not be empty");
    ensure!(
        !rel.contains('\\') && !rel.starts_with('/'),
        "snapshot entry path `{rel}` must be relative slash-separated"
    );
    let path = Path::new(rel);
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                ensure!(
                    s != ".git",
                    "snapshot entry path `{rel}` must not include `.git` metadata"
                );
            }
            _ => bail!("snapshot entry path `{rel}` contains forbidden path component"),
        }
    }
    Ok(())
}

fn validate_snapshot_bounds(
    snapshot: &PackageSnapshot,
    limits: &ConfinedFetchLimits,
) -> Result<()> {
    ensure!(
        snapshot.entries.len() <= limits.max_files,
        "remote package snapshot has {} files, exceeding limit {}",
        snapshot.entries.len(),
        limits.max_files
    );
    let mut total_bytes: usize = 0;
    let mut seen = BTreeSet::new();
    for entry in &snapshot.entries {
        validate_relative_snapshot_path(&entry.path)?;
        ensure!(
            seen.insert(entry.path.as_str()),
            "remote package snapshot contains duplicate path `{}`",
            entry.path
        );
        total_bytes = total_bytes.saturating_add(entry.bytes.len());
        ensure!(
            total_bytes <= limits.max_bytes,
            "remote package snapshot exceeded max_bytes limit ({} bytes)",
            limits.max_bytes
        );
    }
    Ok(())
}

fn collect_snapshot_from_dir(
    root: &Path,
    source_name: String,
    limits: &ConfinedFetchLimits,
) -> Result<PackageSnapshot> {
    let mut entries = Vec::new();
    let mut total_bytes: usize = 0;
    walk_snapshot_dir(root, root, limits, &mut total_bytes, &mut entries)?;
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(PackageSnapshot {
        source_name,
        entries,
    })
}

fn walk_snapshot_dir(
    root: &Path,
    current: &Path,
    limits: &ConfinedFetchLimits,
    total_bytes: &mut usize,
    entries: &mut Vec<PackageSnapshotEntry>,
) -> Result<()> {
    let mut dir_entries = fs::read_dir(current)
        .with_context(|| format!("read fetched snapshot dir `{}`", current.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    dir_entries.sort_by_key(|entry| entry.file_name());

    for entry in dir_entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("inspect fetched path `{}`", path.display()))?;
        let file_type = meta.file_type();
        ensure!(
            !file_type.is_symlink(),
            "fetched package snapshot contains forbidden symlink `{}`",
            path.display()
        );
        let rel = path
            .strip_prefix(root)
            .context("compute relative snapshot path")?
            .to_string_lossy()
            .replace('\\', "/");
        validate_relative_snapshot_path(&rel)?;

        if file_type.is_dir() {
            walk_snapshot_dir(root, &path, limits, total_bytes, entries)?;
        } else if file_type.is_file() {
            ensure!(
                entries.len() < limits.max_files,
                "fetched package snapshot exceeded max_files limit ({})",
                limits.max_files
            );
            let remaining = limits.max_bytes.saturating_sub(*total_bytes);
            let bytes = read_bounded_file(&path, remaining)?;
            *total_bytes = total_bytes.saturating_add(bytes.len());
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                (meta.permissions().mode() & 0o111) != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            entries.push(PackageSnapshotEntry {
                path: rel,
                bytes,
                executable,
            });
        } else {
            bail!(
                "fetched package snapshot contains unsupported non-regular file `{}`",
                path.display()
            );
        }
    }
    Ok(())
}

impl From<&RemoteFetchLimits> for ConfinedFetchLimits {
    fn from(value: &RemoteFetchLimits) -> Self {
        Self {
            max_bytes: value.max_bytes,
            max_files: value.max_files,
            timeout_secs: value.timeout_secs,
        }
    }
}

impl RemoteFetcher for ConfinedRemoteFetcher {
    fn fetch_bytes(
        &self,
        url: &str,
        allowed_origin: &str,
        limits: &RemoteFetchLimits,
    ) -> Result<Vec<u8>> {
        let local_limits = ConfinedFetchLimits::from(limits);
        self.fetch_bytes_confined(url, allowed_origin, &local_limits)
    }

    fn fetch_package_snapshot(
        &self,
        artifact_url: &str,
        allowed_origin: &str,
        expected_commit: Option<&str>,
        limits: &RemoteFetchLimits,
    ) -> Result<PackageSnapshot> {
        let local_limits = ConfinedFetchLimits::from(limits);
        self.fetch_package_snapshot_confined(
            artifact_url,
            allowed_origin,
            expected_commit,
            &local_limits,
        )
    }
}

#[cfg(test)]
#[path = "remote_fetcher/tests.rs"]
mod tests;
