//! Host CLI bridge for Connections/Routing, Projects, Host Grants, and stdin secret entry.
//!
//! Package CRUD runs strictly over `aP` (`/mnt/package`) and Memory reads/search
//! run strictly over `aP` (`/mnt/mem`); this module retains only Host Command Plane
//! adapters (project bindings, saved Host Mount grants, LLM routing, and piped-stdin
//! Host Store secret submission).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

use crate::host_runner::resolve_alan_bin;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingOverview {
    pub accounts: Vec<Value>,
    pub pools: Vec<Value>,
    pub roles: Vec<Value>,
}

pub(crate) fn binding<'a>(rows: &'a [Value], role: &str) -> Option<(&'a str, Option<&'a str>)> {
    let row = rows.iter().find(|r| r["role"] == role)?;
    Some((row["target"].as_str()?, row["reasoning_effort"].as_str()))
}

pub(crate) fn finish_alan_output(args: &[&str], out: Output) -> Result<String> {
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
            r.accounts
                .iter()
                .any(|row| row["id"] == id && row["is_default"] == true),
            "default not confirmed"
        );
    }
    Ok(r)
}

pub fn load_routing_sync() -> Result<RoutingOverview> {
    let list = |kind: &str| -> Result<Vec<Value>> {
        Ok(serde_json::from_str(&run_alan_sync(&[
            kind, "list", "--json",
        ])?)?)
    };
    Ok(RoutingOverview {
        accounts: list("account")?,
        pools: list("pool")?,
        roles: list("role")?,
    })
}

/// Builds CLI arguments for live or stale-aware account quota probing.
pub fn build_quota_refresh_args(account: Option<&str>, stale_secs: Option<u64>) -> Vec<String> {
    let mut args = vec!["account".to_string(), "quota".to_string()];
    if let Some(id) = account.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(id.to_string());
    }
    args.push("--refresh".to_string());
    if let Some(secs) = stale_secs {
        args.push("--stale-secs".to_string());
        args.push(secs.to_string());
    }
    args
}

/// Probes upstream account quotas (forcing live refresh when `stale_secs` is
/// `None`, or SWR refreshing stale/missing accounts when `Some(secs)`), then
/// reloads the updated [`RoutingOverview`].
pub fn refresh_quotas_sync(
    account: Option<&str>,
    stale_secs: Option<u64>,
) -> Result<RoutingOverview> {
    let args = build_quota_refresh_args(account, stale_secs);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let _ = run_alan_sync(&refs)?;
    load_routing_sync()
}

/// Builds CLI arguments for stdin-piped read-only Admin billing key submission.
/// Secrets are never placed in argv.
pub fn build_set_billing_key_args(account: &str) -> Vec<String> {
    vec![
        "account".to_string(),
        "set-billing-key".to_string(),
        account.trim().to_string(),
        "--api-key-stdin".to_string(),
    ]
}

/// Stores an optional read-only OpenAI/Anthropic Admin billing key via child
/// process stdin (never argv) and reloads [`RoutingOverview`].
pub fn set_billing_key_sync(account: &str, secret: &str) -> Result<RoutingOverview> {
    let trimmed = secret.trim();
    anyhow::ensure!(
        !trimmed.is_empty() && !trimmed.contains(['\r', '\n']),
        "billing key must be a single non-empty line"
    );
    let args = build_set_billing_key_args(account);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let _ = run_alan_sync_with_stdin(&refs, trimmed)?;
    load_routing_sync()
}

/// Clears an optional read-only Admin billing key from Host SecretStore and
/// reloads [`RoutingOverview`].
pub fn clear_billing_key_sync(account: &str) -> Result<RoutingOverview> {
    let _ = run_alan_sync(&["account", "clear-billing-key", account.trim()])?;
    load_routing_sync()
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
    pub(crate) fn decision_label(&self, projects: &[Self]) -> String {
        let label = self.display_name();
        if projects
            .iter()
            .any(|p| p.project_key != self.project_key && p.display_name() == label)
        {
            self.canonical_root_path.display().to_string()
        } else {
            label
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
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
    pub revision: u64,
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

pub fn ack_project_inbox_sync(
    dir: &Path,
    project_key: &str,
    run: Option<&str>,
) -> Result<ProjectInboxDto> {
    let dir_str = dir.to_string_lossy();
    let mut args = vec![
        "project",
        "inbox",
        "--path",
        dir_str.as_ref(),
        "--expect-project",
        project_key,
        "--json",
    ];
    match run {
        Some(id) => args.extend(["--ack", id]),
        None => args.push("--ack-all"),
    }
    serde_json::from_str(&run_alan_sync(&args)?).context("parse project Inbox receipt")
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

    #[test]
    fn quota_refresh_and_billing_key_args_match_cli_contract_without_secrets_in_argv() {
        assert_eq!(
            build_quota_refresh_args(None, Some(120)),
            vec!["account", "quota", "--refresh", "--stale-secs", "120"]
        );
        assert_eq!(
            build_quota_refresh_args(None, None),
            vec!["account", "quota", "--refresh"]
        );
        assert_eq!(
            build_quota_refresh_args(Some("openrouter-main"), None),
            vec!["account", "quota", "openrouter-main", "--refresh"]
        );
        let billing_args = build_set_billing_key_args("openai-main");
        assert_eq!(
            billing_args,
            vec![
                "account",
                "set-billing-key",
                "openai-main",
                "--api-key-stdin"
            ]
        );
        assert!(set_billing_key_sync("openai-main", "   ").is_err());
        assert!(set_billing_key_sync("openai-main", "sk-line1\nsk-line2").is_err());
    }
}
