//! Real CLI bridge for `alan` Quartermaster (`q`), Connections/Routing, and Memory.
//!
//! Keeps secrets and System Store writes inside the bundled `alan` binary;
//! never reads or writes credential files directly from the GUI.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host_runner::resolve_alan_bin;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingState {
    Preinstalled,
    Active,
    SkillsOnly,
    Catalog,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Hash)]
pub struct PackageEntry {
    pub id: String,
    pub revision: String,
    pub ownership: String,
    pub state: String,
    pub export_kind: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub summary: String,
    pub root_binding: String,
}

impl PackageEntry {
    pub fn binding_state(&self) -> BindingState {
        if self.ownership == "preinstalled" || self.root_binding == "preinstalled" {
            BindingState::Preinstalled
        } else if self.root_binding.starts_with("active") {
            BindingState::Active
        } else if self.root_binding == "skills" {
            BindingState::SkillsOnly
        } else {
            BindingState::Catalog
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct MemoryListEntry {
    pub domain: String,
    pub relative_path: String,
    pub bytes: usize,
    pub revisions: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MemorySearchHit {
    pub domain: String,
    pub relative_path: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct MemoryListReport {
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub entries: Vec<MemoryListEntry>,
    #[serde(default)]
    pub hits: Vec<MemorySearchHit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MemoryShowReport {
    pub domain: String,
    pub relative_path: String,
    pub bytes: usize,
    pub sha256: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingOverview {
    pub accounts: Vec<String>,
    pub pools: Vec<Value>,
    pub roles: Vec<String>,
    pub connections: Vec<String>,
}

pub(crate) fn binding<'a>(lines: &'a [String], role: &str) -> Option<(&'a str, Option<&'a str>)> {
    let rest = lines.iter().find_map(|l| {
        let (name, rest) = l.trim().split_once(':')?;
        (name.trim() == role).then_some(rest.trim())
    })?;
    let (target, effort) = match rest.rsplit_once(" (effort=") {
        Some((t, e)) => (t.trim(), e.strip_suffix(')').map(str::trim)),
        None => (rest, None),
    };
    (target != "(unbound)").then_some((target, effort))
}

fn finish_alan_output(args: &[&str], out: Output) -> Result<String> {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let msg = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        bail!(
            "`alan {}` failed: {}",
            args.join(" "),
            if msg.is_empty() {
                "unknown error"
            } else {
                &msg
            }
        );
    }
    Ok(stdout)
}

pub fn run_alan_sync(args: &[&str]) -> Result<String> {
    let bin = resolve_alan_bin().ok_or_else(|| {
        anyhow::anyhow!("could not locate `alan` CLI binary beside Alan.app or on PATH")
    })?;
    let out = Command::new(&bin)
        .args(args)
        .output()
        .with_context(|| format!("run `{} {}`", bin.display(), args.join(" ")))?;
    finish_alan_output(args, out)
}

/// Runs `alan` with `stdin_payload` piped over child stdin and closed before
/// waiting for exit. Never logs or embeds `stdin_payload` in error messages.
pub fn run_alan_sync_with_stdin(args: &[&str], stdin_payload: &str) -> Result<String> {
    let bin = resolve_alan_bin().ok_or_else(|| {
        anyhow::anyhow!("could not locate `alan` CLI binary beside Alan.app or on PATH")
    })?;
    let mut child = Command::new(&bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn `{} {}`", bin.display(), args.join(" ")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_payload.as_bytes())
            .context("write secret payload to `alan` stdin")?;
    }
    let out = child
        .wait_with_output()
        .with_context(|| format!("wait for `{} {}`", bin.display(), args.join(" ")))?;
    finish_alan_output(args, out)
}

pub fn parse_q_list_json(raw: &str) -> Result<Vec<PackageEntry>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(trimmed).context("parse `alan q list --json` output")
}

pub fn list_packages_sync() -> Result<Vec<PackageEntry>> {
    let raw = run_alan_sync(&["q", "list", "--json"])?;
    parse_q_list_json(&raw)
}

pub fn install_package_sync(dir: &Path, id: Option<&str>, enable: bool) -> Result<String> {
    let dir_s = dir.display().to_string();
    let mut args = vec!["q", "install"];
    if let Some(name) = id {
        args.push("--name");
        args.push(name);
    }
    args.push(&dir_s);
    let out = run_alan_sync(&args)?;
    if enable && let Some(name) = id {
        run_alan_sync(&["q", "enable", name])?;
    }
    Ok(out)
}

pub fn enable_package_sync(id: &str) -> Result<String> {
    run_alan_sync(&["q", "enable", id])
}

pub fn disable_package_sync(id: &str) -> Result<String> {
    run_alan_sync(&["q", "disable", id])
}

pub fn uninstall_package_sync(id: &str) -> Result<String> {
    let _ = run_alan_sync(&["q", "disable", id]);
    run_alan_sync(&["q", "uninstall", id])
}

pub fn inspect_package_sync(id: &str) -> Result<String> {
    run_alan_sync(&["q", "inspect", id])
}

pub(crate) fn save_role_sync(
    role: &str,
    target: &str,
    effort: Option<&str>,
) -> Result<RoutingOverview> {
    let mut args = vec!["role", "set", role, target];
    if let Some(e) = effort {
        args.extend(["--effort", e])
    }
    run_alan_sync(&args)?;
    let r = load_routing_sync()?;
    anyhow::ensure!(
        binding(&r.roles, role) == Some((target, effort)),
        "binding not confirmed"
    );
    if role == "default"
        && let Some((id, _)) = target
            .strip_prefix("accounts/")
            .and_then(|v| v.split_once("/call/"))
    {
        anyhow::ensure!(
            r.connections
                .iter()
                .any(|l| l.strip_prefix("default_profile: ") == Some(id)),
            "default not confirmed"
        );
    }
    Ok(r)
}

pub fn load_routing_sync() -> Result<RoutingOverview> {
    let lines = |args: &[&str]| -> Vec<String> {
        run_alan_sync(args)
            .map(|s| {
                s.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(RoutingOverview {
        connections: lines(&["connection", "list"]),
        accounts: lines(&["account", "list"]),
        pools: run_alan_sync(&["pool", "list", "--json"])
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        roles: lines(&["role", "list"]),
    })
}

pub fn list_memory_sync(domain: Option<&str>, query: Option<&str>) -> Result<MemoryListReport> {
    let mut args = vec!["memory", "list", "--json"];
    if let Some(d) = domain
        && !d.trim().is_empty()
    {
        args.push("--domain");
        args.push(d);
    }
    if let Some(q) = query
        && !q.trim().is_empty()
    {
        args.push("--query");
        args.push(q);
    }
    let out = run_alan_sync(&args)?;
    serde_json::from_str(&out).context("decode `alan memory list --json`")
}

pub fn show_memory_sync(domain: Option<&str>, target: &str) -> Result<MemoryShowReport> {
    let mut args = vec!["memory", "show", target, "--json"];
    if let Some(d) = domain
        && !d.trim().is_empty()
        && d != "all"
    {
        args.push("--domain");
        args.push(d);
    }
    let out = run_alan_sync(&args)?;
    serde_json::from_str(&out).context("decode `alan memory show --json`")
}

pub fn canonical_package_id(raw: &str) -> Result<String> {
    let mut out = String::new();
    let mut last_dash = true;
    for c in raw.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    ensure!(!trimmed.is_empty(), "invalid MCP server identifier: {raw}");
    Ok(trimmed)
}

static MCP_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertedMcpPackage {
    pub id: String,
    pub toml: String,
    pub launcher: Option<String>,
}

fn requires_package_fetch_network(command: &str) -> bool {
    let base = Path::new(command.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    matches!(base, "npx" | "uvx" | "pnpx" | "bunx")
}

/// Convert standard Claude/Cursor `mcp.json` (`{"mcpServers": { ... }}`) into
/// package manifests plus optional `bin/run.sh` wrapper scripts.
///
/// `capability` is intentionally omitted so `alan-service-manager` applies its
/// canonical defaults (`unknown` for `stdio`, `network` for `streamable_http`).
/// When `allow_stdio_network` is `false`, package-fetching launchers (`npx`,
/// `uvx`, `pnpx`, `bunx`) are rejected instead of failing silently inside OS
/// network confinement.
pub fn convert_mcp_json_packages(
    raw_json: &str,
    allow_stdio_network: bool,
) -> Result<Vec<ConvertedMcpPackage>> {
    let root: Value = serde_json::from_str(raw_json.trim()).context("parse mcp.json")?;
    let servers = root
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("mcp.json must contain a top-level `mcpServers` object"))?;
    ensure!(
        !servers.is_empty(),
        "`mcpServers` contains no server entries"
    );

    let mut seen_ids = BTreeSet::new();
    let mut manifests = Vec::new();
    for (raw_name, spec) in servers {
        let id = canonical_package_id(raw_name)?;
        ensure!(
            seen_ids.insert(id.clone()),
            "duplicate canonical MCP server id `{id}` from `{raw_name}`"
        );
        let obj = spec
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("MCP server `{raw_name}` must be a JSON object"))?;

        let mut toml = String::new();
        toml.push_str("schema_version = 1\n");
        toml.push_str("kind = \"mcp\"\n");
        toml.push_str(&format!(
            "description = {}\n\n",
            toml_quote(&format!("MCP server imported from {raw_name}"))
        ));
        toml.push_str("[mcp]\n");
        toml.push_str(&format!("id = {}\n", toml_quote(&id)));

        if let Some(url) = obj.get("url").and_then(Value::as_str) {
            ensure!(!url.trim().is_empty(), "`{raw_name}` url cannot be empty");
            toml.push_str("\n[mcp.transport]\n");
            toml.push_str("type = \"streamable_http\"\n");
            toml.push_str(&format!("url = {}\n", toml_quote(url)));
            let headers = string_map(obj.get("headers"));
            if !headers.is_empty() {
                toml.push_str("\n[mcp.transport.headers]\n");
                for (k, v) in headers {
                    toml.push_str(&format!("{} = {}\n", toml_quote(&k), toml_quote(&v)));
                }
            }
            manifests.push(ConvertedMcpPackage {
                id,
                toml,
                launcher: None,
            });
        } else if let Some(command) = obj.get("command").and_then(Value::as_str) {
            ensure!(
                !command.trim().is_empty(),
                "`{raw_name}` command cannot be empty"
            );
            ensure!(
                !command.contains('\0'),
                "`{raw_name}` command contains NUL bytes"
            );
            ensure!(
                allow_stdio_network || !requires_package_fetch_network(command),
                "MCP server `{raw_name}` uses `{command}`, which fetches packages over the network; enable `Allow network` for stdio MCP imports before installing"
            );
            let args: Vec<String> = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            toml.push_str("\n[mcp.transport]\n");
            toml.push_str("type = \"stdio\"\n");
            if allow_stdio_network {
                toml.push_str("allow_network = true\n");
            }
            toml.push_str("command = \"bin/run.sh\"\n");
            let rendered_args = args
                .iter()
                .map(|a| toml_quote(a))
                .collect::<Vec<_>>()
                .join(", ");
            toml.push_str(&format!("args = [{rendered_args}]\n"));
            let env = string_map(obj.get("env"));
            if !env.is_empty() {
                toml.push_str("\n[mcp.transport.env]\n");
                for (k, v) in env {
                    toml.push_str(&format!("{} = {}\n", toml_quote(&k), toml_quote(&v)));
                }
            }
            let launcher = format!(
                "#!/usr/bin/env sh\nexec {} \"$@\"\n",
                sh_single_quote(command)
            );
            manifests.push(ConvertedMcpPackage {
                id,
                toml,
                launcher: Some(launcher),
            });
        } else {
            bail!("MCP server `{raw_name}` must specify either `command` or `url`");
        }
    }
    Ok(manifests)
}

pub fn install_mcp_json_sync(
    raw_json: &str,
    allow_stdio_network: bool,
    enable: bool,
) -> Result<Vec<String>> {
    let items = convert_mcp_json_packages(raw_json, allow_stdio_network)?;
    let seq = MCP_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("alan-gui-mcp-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&base)?;
    let _guard = TempDirGuard(base.clone());
    let mut installed = Vec::new();
    for pkg in items {
        let pkg_dir = base.join(&pkg.id);
        std::fs::create_dir_all(&pkg_dir)?;
        std::fs::write(pkg_dir.join("alan-package.toml"), pkg.toml)?;
        if let Some(script) = pkg.launcher {
            let bin_dir = pkg_dir.join("bin");
            std::fs::create_dir_all(&bin_dir)?;
            let script_path = bin_dir.join("run.sh");
            std::fs::write(&script_path, script)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(&script_path)?.permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&script_path, perms)?;
            }
        }
        install_package_sync(&pkg_dir, Some(&pkg.id), enable)?;
        installed.push(pkg.id);
    }
    Ok(installed)
}

fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn string_map(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = val.and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

fn toml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ProjectCountsDto {
    #[serde(default)]
    pub running: usize,
    #[serde(default)]
    pub idle: usize,
    #[serde(default)]
    pub paused_error: usize,
    #[serde(default)]
    pub archived: usize,
}

impl ProjectCountsDto {
    pub fn active_non_archived(&self) -> usize {
        self.running + self.idle + self.paused_error
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CronStreamPolicyDto {
    pub workflow_id: String,
    #[serde(default)]
    pub max_consecutive_failures: u32,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub compaction_threshold_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct WorkstreamDto {
    pub name: String,
    pub scope: String,
    pub persistence: String,
    pub state: String,
    pub write_mode: String,
    #[serde(default)]
    pub worktree_ref: Option<String>,
    #[serde(default)]
    pub cron_binding: Option<CronStreamPolicyDto>,
    #[serde(default)]
    pub updated_at: String,
}

impl WorkstreamDto {
    pub fn summary_meta(&self) -> String {
        let p = match self.persistence.as_str() {
            "one_off" => "one-off",
            other => other,
        };
        let w = match self.write_mode.as_str() {
            "shared_queue" => "shared queue",
            "read_only" => "read-only",
            other => other,
        };
        format!("{p} · {w}")
    }

    pub fn compact_mode(&self) -> &'static str {
        match self.write_mode.as_str() {
            "worktree" => "worktree",
            "shared_queue" => "shared",
            _ => "read-only",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProjectRecordDto {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    #[serde(default)]
    pub grant_ref: Option<String>,
    #[serde(default)]
    pub counts: ProjectCountsDto,
    #[serde(default)]
    pub active_non_archived: usize,
    #[serde(default)]
    pub unread_inbox_count: usize,
    #[serde(default)]
    pub streams: Vec<WorkstreamDto>,
}

impl ProjectRecordDto {
    pub fn display_name(&self) -> String {
        self.canonical_root_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| self.project_key.clone())
    }

    pub fn path_exists(&self) -> bool {
        self.canonical_root_path.is_dir()
    }
}

#[derive(Clone, Debug, Deserialize)]
struct ProjectListDto {
    projects: Vec<ProjectRecordDto>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectStreamsDto {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    pub counts: ProjectCountsDto,
    pub streams: Vec<WorkstreamDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InboxDigestDto {
    pub run_id: String,
    pub workflow_id: String,
    #[serde(default)]
    pub stream_name: Option<String>,
    pub status: String,
    pub summary: String,
    pub created_at: String,
    #[serde(default)]
    pub digested_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ProjectInboxDto {
    pub project_key: String,
    pub unread_count: usize,
    #[serde(default)]
    pub acknowledged_count: Option<usize>,
    pub entries: Vec<InboxDigestDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SavedGrantDto {
    pub id: String,
    pub label: String,
    pub namespace_path: String,
    pub canonical_path: PathBuf,
    pub access: String,
    #[serde(default)]
    pub revoked: bool,
}

impl SavedGrantDto {
    pub fn is_read_write(&self) -> bool {
        matches!(
            self.access.trim().to_ascii_lowercase().as_str(),
            "read_write" | "read-write" | "rw"
        )
    }
}

pub fn canonical_grant_id_for_path(host_path: &Path) -> String {
    let canonical = std::fs::canonicalize(host_path).unwrap_or_else(|_| host_path.to_path_buf());
    let base = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("mount");
    let mut slug = String::new();
    let mut last_dash = true;
    for c in base.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "mount" } else { slug };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canonical.to_string_lossy().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("gui-{slug}-{:08x}", hash as u32)
}

pub fn list_host_grants_sync() -> Result<Vec<SavedGrantDto>> {
    let raw = run_alan_sync(&["host", "grant", "list", "--json"])?;
    let grants: Vec<SavedGrantDto> =
        serde_json::from_str(&raw).context("parse `alan host grant list --json`")?;
    Ok(grants.into_iter().filter(|g| !g.revoked).collect())
}

pub fn save_host_grant_sync(id: &str, host_path: &Path, read_write: bool) -> Result<SavedGrantDto> {
    let path_str = host_path.to_string_lossy();
    let access = if read_write {
        "read-write"
    } else {
        "read-only"
    };
    let raw = run_alan_sync(&[
        "host",
        "grant",
        "save",
        id,
        path_str.as_ref(),
        "--access",
        access,
        "--json",
    ])?;
    serde_json::from_str(&raw).context("parse `alan host grant save --json`")
}

pub fn list_projects_sync() -> Result<Vec<ProjectRecordDto>> {
    let raw = run_alan_sync(&["project", "list", "--json"])?;
    let report: ProjectListDto =
        serde_json::from_str(&raw).context("parse `alan project list --json`")?;
    Ok(report.projects)
}

pub fn bind_project_sync(dir: &Path, grant_ref: Option<&str>) -> Result<ProjectRecordDto> {
    let dir_str = dir.to_string_lossy();
    let mut args = vec!["project", "bind", dir_str.as_ref()];
    if let Some(grant) = grant_ref.filter(|g| !g.trim().is_empty()) {
        args.push("--grant");
        args.push(grant.trim());
    }
    args.push("--json");
    let raw = run_alan_sync(&args)?;
    serde_json::from_str(&raw).context("parse `alan project bind --json`")
}

pub fn unbind_project_sync(project_key: &str) -> Result<()> {
    let args = ["project", "unbind", "--key", project_key.trim(), "--json"];
    let _ = run_alan_sync(&args)?;
    Ok(())
}

pub fn create_workstream_sync(
    dir: &Path,
    name: &str,
    scope: &str,
    persistence: &str,
    write_mode: &str,
) -> Result<ProjectStreamsDto> {
    let dir_str = dir.to_string_lossy();
    let args = [
        "project",
        "streams",
        "--path",
        dir_str.as_ref(),
        "--create",
        name.trim(),
        "--scope",
        scope.trim(),
        "--persistence",
        persistence,
        "--write-mode",
        write_mode,
        "--json",
    ];
    let raw = run_alan_sync(&args)?;
    serde_json::from_str(&raw).context("parse `alan project streams --create --json`")
}

pub fn archive_workstream_sync(dir: &Path, name: &str) -> Result<ProjectStreamsDto> {
    let dir_str = dir.to_string_lossy();
    let args = [
        "project",
        "streams",
        "--path",
        dir_str.as_ref(),
        "--archive",
        name.trim(),
        "--json",
    ];
    let raw = run_alan_sync(&args)?;
    serde_json::from_str(&raw).context("parse `alan project streams --archive --json`")
}

pub fn list_project_inbox_sync(dir: &Path, project_key: &str) -> Result<ProjectInboxDto> {
    let dir_str = dir.to_string_lossy();
    let raw = run_alan_sync(&[
        "project",
        "inbox",
        "--path",
        dir_str.as_ref(),
        "--expect-project",
        project_key,
        "--all",
        "--json",
    ])?;
    serde_json::from_str(&raw).context("parse `alan project inbox --all --json`")
}

pub fn ack_project_inbox_sync(dir: &Path, project_key: &str) -> Result<ProjectInboxDto> {
    let dir_str = dir.to_string_lossy();
    let raw = run_alan_sync(&[
        "project",
        "inbox",
        "--path",
        dir_str.as_ref(),
        "--expect-project",
        project_key,
        "--ack-all",
        "--json",
    ])?;
    serde_json::from_str(&raw).context("parse `alan project inbox --ack-all --json`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_project_list_and_inbox_dtos() {
        let list_json = r#"{
            "projects": [{
                "project_key": "proj_abc",
                "canonical_root_path": "/tmp/alan-work",
                "grant_ref": "alan-work",
                "counts": { "running": 1, "idle": 1, "paused_error": 0, "archived": 2 },
                "active_non_archived": 2,
                "unread_inbox_count": 1,
                "streams": [{
                    "name": "api-refactor",
                    "scope": "Split HTTP module",
                    "persistence": "persistent",
                    "state": "idle",
                    "write_mode": "worktree",
                    "cron_binding": {
                        "workflow_id": "nightly-audit",
                        "max_consecutive_failures": 3,
                        "consecutive_failures": 1,
                        "compaction_threshold_tokens": 32000,
                        "per_run_budget_usd": 1.25
                    },
                    "updated_at": "2026-12-04T00:00:00Z"
                }]
            }]
        }"#;
        let list: ProjectListDto = serde_json::from_str(list_json).unwrap();
        assert_eq!(list.projects.len(), 1);
        assert_eq!(list.projects[0].display_name(), "alan-work");
        assert_eq!(list.projects[0].streams[0].write_mode, "worktree");
        assert_eq!(
            list.projects[0].streams[0]
                .cron_binding
                .as_ref()
                .map(|c| c.workflow_id.as_str()),
            Some("nightly-audit")
        );

        let inbox_json = r#"{
            "project_key": "proj_abc",
            "unread_count": 1,
            "entries": [{
                "run_id": "run-1",
                "workflow_id": "nightly",
                "stream_name": "audit",
                "evidence_ref": "/private/store/trace",
                "status": "ok",
                "summary": "Clean pass",
                "created_at": "2026-12-04T00:00:00Z"
            }]
        }"#;
        let inbox: ProjectInboxDto = serde_json::from_str(inbox_json).unwrap();
        assert!(serde_json::from_str::<ProjectInboxDto>(r#"{"project_key":"proj_abc"}"#).is_err());
        assert_eq!(inbox.entries[0].stream_name.as_deref(), Some("audit"));
        assert_eq!(inbox.unread_count, 1);
        assert_eq!(inbox.entries[0].workflow_id, "nightly");
        assert!(!format!("{inbox:?}").contains("/private/store"));
    }

    #[test]
    fn converts_stdio_and_http_mcp_json_to_package_toml() {
        let json = r#"{
            "mcpServers": {
                "File System": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
                },
                "remoteDocs": {
                    "url": "https://example.com/mcp",
                    "headers": { "X-Client": "alan" }
                }
            }
        }"#;
        let confined_err = convert_mcp_json_packages(json, false).unwrap_err();
        assert!(
            confined_err.to_string().contains("Allow network"),
            "{confined_err:#}"
        );

        let pkgs = convert_mcp_json_packages(json, true).expect("valid mcp.json");
        assert_eq!(pkgs.len(), 2);
        let fs_pkg = pkgs.iter().find(|p| p.id == "file-system").unwrap();
        assert!(fs_pkg.toml.contains("kind = \"mcp\""));
        assert!(!fs_pkg.toml.contains("capability"));
        assert!(fs_pkg.toml.contains("type = \"stdio\""));
        assert!(fs_pkg.toml.contains("allow_network = true"));
        assert!(fs_pkg.toml.contains("command = \"bin/run.sh\""));
        assert!(
            fs_pkg
                .launcher
                .as_deref()
                .is_some_and(|s| s.contains("exec 'npx' \"$@\""))
        );
        let http_pkg = pkgs.iter().find(|p| p.id == "remotedocs").unwrap();
        assert!(http_pkg.toml.contains("type = \"streamable_http\""));
        assert!(!http_pkg.toml.contains("capability"));
        assert!(http_pkg.toml.contains("url = \"https://example.com/mcp\""));
        assert!(http_pkg.launcher.is_none());

        let local_json = r#"{"mcpServers":{"local":{"command":"my-local-mcp"}}}"#;
        let local_pkgs = convert_mcp_json_packages(local_json, false).expect("confined local ok");
        assert!(!local_pkgs[0].toml.contains("allow_network"));
    }

    #[test]
    fn rejects_duplicate_canonical_mcp_server_ids() {
        let json = r#"{
            "mcpServers": {
                "my_srv": { "command": "my-srv-a" },
                "my-srv": { "command": "my-srv-b" }
            }
        }"#;
        let err = convert_mcp_json_packages(json, false).unwrap_err();
        assert!(
            err.to_string()
                .contains("duplicate canonical MCP server id"),
            "{err:#}"
        );
    }

    #[test]
    fn parses_q_list_json_and_memory_json() {
        assert!(parse_q_list_json("[]").unwrap().is_empty());
        assert!(parse_q_list_json("   ").unwrap().is_empty());
        assert!(parse_q_list_json("not json").is_err());

        let raw = r#"[
            {"id":"git-skill","revision":"r1","ownership":"preinstalled","state":"installed","export_kind":"skill","skills":["git"],"summary":"Git helpers (with spaces & quotes)","root_binding":"preinstalled"},
            {"id":"fs-mcp","revision":"r2","ownership":"installed","state":"installed","export_kind":"mcp","skills":[],"summary":"mcps=fs-mcp","root_binding":"active(ro,net)"},
            {"id":"guide-pack","revision":"r3","ownership":"installed","state":"installed","export_kind":"skill","skills":["guide"],"summary":"Guide pack","root_binding":"skills"},
            {"id":"idle-pack","revision":"r4","ownership":"installed","state":"installed","export_kind":"mcp","skills":[],"summary":"","root_binding":"catalog"}
        ]"#;
        let pkgs = parse_q_list_json(raw).unwrap();
        assert_eq!(pkgs.len(), 4);
        assert_eq!(pkgs[0].binding_state(), BindingState::Preinstalled);
        assert_eq!(pkgs[0].skills, vec!["git"]);
        assert_eq!(pkgs[0].summary, "Git helpers (with spaces & quotes)");
        assert_eq!(pkgs[1].export_kind, "mcp");
        assert_eq!(pkgs[1].root_binding, "active(ro,net)");
        assert_eq!(pkgs[1].binding_state(), BindingState::Active);
        assert_eq!(pkgs[2].binding_state(), BindingState::SkillsOnly);
        assert_eq!(pkgs[3].binding_state(), BindingState::Catalog);

        let mem: MemoryListReport = serde_json::from_str(
            r#"{"domains":["default"],"entries":[{"domain":"default","relative_path":"USER.md","bytes":42,"revisions":2}]}"#,
        )
        .unwrap();
        assert_eq!(mem.entries.len(), 1);
        assert_eq!(mem.entries[0].relative_path, "USER.md");
    }

    #[test]
    fn saved_grant_dto_parses_and_canonical_id_is_valid() {
        let raw = r#"[{
            "id": "notes-ro",
            "label": "Notes",
            "namespace_path": "/mnt/notes-ro",
            "canonical_path": "/tmp/notes",
            "access": "read_only",
            "revoked": false
        }]"#;
        let grants: Vec<SavedGrantDto> = serde_json::from_str(raw).unwrap();
        assert_eq!(grants.len(), 1);
        assert!(!grants[0].is_read_write());
        let id = canonical_grant_id_for_path(Path::new("/tmp/My Notes!"));
        assert!(id.starts_with("gui-my-notes-"));
        assert!(
            id.len() <= 64
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }
}
