//! Command dispatch, bounded aP reads, and fail-closed validation for `alan rpc` and `alan mcp-serve`.

use std::path::{Component, Path, PathBuf};

use alan_agent_engine::TrustPosture;
use alan_agent_protocol::{
    ContentPart, InputIntent, InputMode, MemorySearchHit, UiActivitySnapshot, UiActivityState,
    UiQueueSnapshot, memory_recall_query,
};
use alan_ap::FileKind;
use alan_os_host::{RootAgentClient, SavedProjectGrantRecord, SavedProjectGrantStore};
use alan_service_manager::HostMountAccess;
use alan_shell::Shell;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cli::attachments::load_image_attachment;

use super::protocol::*;

const DEFAULT_READ_MAX_BYTES: usize = 256 * 1024;
const MAX_READ_CAP_BYTES: usize = 4 * 1024 * 1024;

/// Result of a bounded non-blocking `aP` read.
pub(crate) struct BoundedReadResult {
    pub(crate) kind: FileKind,
    pub(crate) bytes: Vec<u8>,
    pub(crate) next_offset: u64,
    pub(crate) total_bytes: u64,
    pub(crate) truncated: bool,
}

/// Read up to `max_bytes` from `path` starting at `offset` without blocking on live streams.
pub(crate) async fn read_bounded_ap_file(
    shell: &Shell,
    path: &str,
    offset: u64,
    max_bytes: usize,
) -> Result<BoundedReadResult> {
    let valid_path = validate_ns_path(path)?;
    let cap = max_bytes.clamp(1, MAX_READ_CAP_BYTES);
    let stat = shell
        .stat(&valid_path)
        .await
        .map_err(|code| anyhow::anyhow!("stat `{valid_path}` failed: {code:?}"))?;
    if stat.qid.kind == FileKind::Dir {
        bail!("`{valid_path}` is a directory");
    }
    let total_bytes = stat.length;
    if stat.qid.kind == FileKind::Stream && offset >= total_bytes {
        return Ok(BoundedReadResult {
            kind: FileKind::Stream,
            bytes: Vec::new(),
            next_offset: total_bytes,
            total_bytes,
            truncated: false,
        });
    }
    let read_limit = if stat.qid.kind == FileKind::Stream {
        total_bytes.saturating_sub(offset).min(cap as u64) as usize
    } else {
        cap + 1
    };
    let mut tail = shell
        .tail_from(&valid_path, offset)
        .await
        .map_err(|code| anyhow::anyhow!("open `{valid_path}` failed: {code:?}"))?;
    let mut bytes = Vec::new();
    while bytes.len() < read_limit {
        let want = (read_limit - bytes.len()).min(65_536) as u32;
        match tail.read(want).await {
            Ok(chunk) if !chunk.is_empty() => bytes.extend_from_slice(&chunk),
            Ok(_) => break,
            Err(code) => {
                let _ = tail.close().await;
                bail!("read `{valid_path}` failed: {code:?}");
            }
        }
    }
    let _ = tail.close().await;
    let truncated = if stat.qid.kind == FileKind::Stream {
        offset + (bytes.len() as u64) < total_bytes
    } else if bytes.len() > cap {
        bytes.truncate(cap);
        true
    } else {
        false
    };
    let next_offset = offset + bytes.len() as u64;
    Ok(BoundedReadResult {
        kind: stat.qid.kind,
        bytes,
        next_offset,
        total_bytes: total_bytes.max(next_offset),
        truncated,
    })
}

#[cfg(test)]
pub(crate) use super::protocol::classify_control_error;
pub(crate) use super::protocol::{
    classify_control_error_for_target, enforce_posture_ceiling, parse_confined_posture,
    validate_agent_target, validate_checkpoint_sha256, validate_ns_path,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedGrantCwd {
    pub(crate) namespace_path: PathBuf,
    pub(crate) host_path: PathBuf,
}

/// Resolve an explicit `cwd` strictly inside explicitly activated Host Mount `grants`.
pub(crate) fn resolve_granted_cwd(
    store: Option<&SavedProjectGrantStore>,
    grants: &[String],
    explicit_cwd: Option<&Path>,
    ambient_cwd: Option<&Path>,
) -> Result<(Option<ResolvedGrantCwd>, Vec<SavedProjectGrantRecord>)> {
    let active = grants
        .iter()
        .map(|id| {
            store
                .context("Host Mount saved grant store is unavailable")?
                .revalidate_grant(id)
        })
        .collect::<Result<Vec<_>>>()?;
    let cwd = resolve_active_cwd(&active, explicit_cwd, ambient_cwd)?;
    Ok((cwd, active))
}

/// Resolve against the same saved records used to request the session mounts.
fn resolve_active_cwd(
    active: &[SavedProjectGrantRecord],
    explicit_cwd: Option<&Path>,
    ambient_cwd: Option<&Path>,
) -> Result<Option<ResolvedGrantCwd>> {
    if active.is_empty() {
        if let Some(cwd) = explicit_cwd {
            bail!(
                "Directory `{}` is not mounted by an explicit grant. Save a grant with `alan host grant save <id> {}` and pass `--grant <id>`.",
                cwd.display(),
                cwd.display()
            );
        }
        return Ok(None);
    }
    if let Some(cwd) = explicit_cwd {
        if let Some(resolved) = resolve_cwd_against_grants(active, cwd)? {
            return Ok(Some(resolved));
        }
        bail!(
            "Requested cwd `{}` is outside activated grants ({})",
            cwd.display(),
            active
                .iter()
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if let Some(ambient) = ambient_cwd
        && let Some(resolved) = resolve_host_against_grants(active, ambient)
    {
        return Ok(Some(resolved));
    }
    let selected = active
        .iter()
        .find(|g| g.access == HostMountAccess::ReadWrite)
        .or_else(|| active.first())
        .context("no activated Host Mount grant available")?;
    Ok(Some(ResolvedGrantCwd {
        namespace_path: PathBuf::from(&selected.namespace_path),
        host_path: selected.canonical_path.clone(),
    }))
}

fn resolve_cwd_against_grants(
    grants: &[SavedProjectGrantRecord],
    requested: &Path,
) -> Result<Option<ResolvedGrantCwd>> {
    if requested.starts_with("/mnt/grants")
        && let Some(normalized) = normalize_abs_path(requested)
        && let Some(grant) = grants
            .iter()
            .filter(|g| normalized.starts_with(&g.namespace_path))
            .max_by_key(|g| Path::new(&g.namespace_path).components().count())
    {
        let suffix = normalized
            .strip_prefix(&grant.namespace_path)
            .context("prefix")?;
        let canonical =
            std::fs::canonicalize(grant.canonical_path.join(suffix)).with_context(|| {
                format!(
                    "cwd `{}` missing under grant `{}`",
                    requested.display(),
                    grant.id
                )
            })?;
        ensure!(
            canonical.is_dir(),
            "requested cwd `{}` is not a directory",
            requested.display()
        );
        ensure!(
            canonical.starts_with(&grant.canonical_path),
            "cwd `{}` escapes grant `{}`",
            requested.display(),
            grant.id
        );
        let vsuf = canonical
            .strip_prefix(&grant.canonical_path)
            .context("prefix")?;
        return Ok(Some(ResolvedGrantCwd {
            namespace_path: join_ns_suffix(&grant.namespace_path, vsuf),
            host_path: canonical,
        }));
    }
    Ok(resolve_host_against_grants(grants, requested))
}

fn resolve_host_against_grants(
    grants: &[SavedProjectGrantRecord],
    host_dir: &Path,
) -> Option<ResolvedGrantCwd> {
    let canonical = std::fs::canonicalize(host_dir)
        .ok()
        .filter(|p| p.is_dir())?;
    let matched = grants
        .iter()
        .filter(|g| canonical.starts_with(&g.canonical_path))
        .max_by_key(|g| g.canonical_path.components().count())?;
    let suffix = canonical.strip_prefix(&matched.canonical_path).ok()?;
    Some(ResolvedGrantCwd {
        namespace_path: join_ns_suffix(&matched.namespace_path, suffix),
        host_path: canonical,
    })
}

fn join_ns_suffix(root: &str, suffix: &Path) -> PathBuf {
    if suffix.as_os_str().is_empty() {
        PathBuf::from(root)
    } else {
        Path::new(root).join(suffix)
    }
}

fn normalize_abs_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::from("/");
    for c in path.components() {
        match c {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(p) => normalized.push(p),
            Component::Prefix(_) => return None,
        }
    }
    Some(normalized)
}

/// Execution context for `alan rpc` command handling.
pub(crate) struct RpcContext {
    pub(crate) shell: Shell,
    pub(crate) default_target: String,
    pub(crate) boot_ceiling: Option<TrustPosture>,
}

impl RpcContext {
    fn resolve_target(&self, target: Option<&str>) -> Result<String> {
        match target {
            Some(t) => validate_agent_target(t),
            None => Ok(self.default_target.clone()),
        }
    }

    fn client(&self, target: Option<&str>) -> Result<RootAgentClient> {
        Ok(RootAgentClient::new(
            self.shell.clone(),
            self.resolve_target(target)?,
        ))
    }

    fn execution_client(&self, target: Option<&str>) -> Result<RootAgentClient> {
        let resolved = self.resolve_target(target)?;
        ensure!(
            resolved == self.default_target,
            "execution target `{resolved}` does not match RPC session target `{}`; attach a separate `alan rpc --attach --target {resolved}` session or use `alan mcp-serve`",
            self.default_target
        );
        Ok(RootAgentClient::new(self.shell.clone(), resolved))
    }
}

/// Dispatch one parsed RPC command and return a correlated `RpcResponse`.
pub(crate) async fn execute_rpc_command(
    ctx: &RpcContext,
    id: Option<Value>,
    command: &str,
    payload: Value,
) -> RpcResponse {
    let error_target = payload
        .get("target")
        .and_then(Value::as_str)
        .and_then(|t| validate_agent_target(t).ok())
        .or_else(|| {
            payload
                .get("path")
                .and_then(Value::as_str)
                .and_then(extract_agent_target)
        })
        .unwrap_or_else(|| ctx.default_target.clone());
    match dispatch_rpc_command(ctx, command, payload).await {
        Ok(data) => RpcResponse::ok(id, command, data),
        Err(err) => {
            RpcResponse::err_for_target(id, command, format!("{err:#}"), Some(&error_target))
        }
    }
}

async fn write_ctl_ack(ctx: &RpcContext, target: Option<&str>, cmd: &str) -> Result<Value> {
    let client = ctx.execution_client(target)?;
    let ctl_id = Uuid::new_v4().to_string();
    client.write_ctl_correlated(&ctl_id, cmd).await?;
    Ok(json!({ "ok": true, "ctl_id": ctl_id }))
}

async fn dispatch_rpc_command(ctx: &RpcContext, command: &str, payload: Value) -> Result<Value> {
    match command {
        "submit" | "prompt" => handle_submit(ctx, payload).await,
        "interrupt" => {
            let p: InterruptParams = serde_json::from_value(payload)?;
            ctx.execution_client(p.target.as_deref())?
                .interrupt(p.submission_id.as_deref())
                .await?;
            Ok(json!({ "ok": true, "submission_id": p.submission_id }))
        }
        "clear_queue" => {
            let p: TargetOnlyParams = serde_json::from_value(payload)?;
            write_ctl_ack(ctx, p.target.as_deref(), "queue-v1 discard").await
        }
        "continue_queue" => {
            let p: TargetOnlyParams = serde_json::from_value(payload)?;
            write_ctl_ack(ctx, p.target.as_deref(), "queue-v1 continue").await
        }
        "reset_session" => {
            let p: TargetOnlyParams = serde_json::from_value(payload)?;
            write_ctl_ack(ctx, p.target.as_deref(), "reset-session").await
        }
        "respond_yield" => {
            let p: RespondYieldParams = serde_json::from_value(payload)?;
            ensure!(
                !p.request_id.trim().is_empty() && !p.request_id.contains(['/', '\0']),
                "invalid `request_id`"
            );
            let encoded = match &p.response {
                Value::String(s) => s.clone(),
                other => serde_json::to_string(other)?,
            };
            ctx.execution_client(p.target.as_deref())?
                .respond_request(&p.request_id, &encoded)
                .await?;
            Ok(json!({ "ok": true, "request_id": p.request_id }))
        }
        "compact" => {
            let p: CompactParams = serde_json::from_value(payload)?;
            ensure!(
                p.focus.as_deref().is_none_or(|f| f.trim().is_empty()),
                "`compact` focus is not supported by machine/ctl"
            );
            write_ctl_ack(ctx, p.target.as_deref(), "compact").await
        }
        "rollback" => {
            let p: RollbackParams = serde_json::from_value(payload)?;
            let turns = p.turns.unwrap_or(1);
            ensure!(turns >= 1, "`turns` must be >= 1");
            let mut out =
                write_ctl_ack(ctx, p.target.as_deref(), &format!("rollback {turns}")).await?;
            out["turns"] = json!(turns);
            Ok(out)
        }
        "rollback_if_current" => {
            let p: RollbackIfCurrentParams = serde_json::from_value(payload)?;
            let checkpoint = validate_checkpoint_sha256(&p.checkpoint)?;
            let turns = p.turns.unwrap_or(1);
            ensure!(turns >= 1, "`turns` must be >= 1");
            let mut out = write_ctl_ack(
                ctx,
                p.target.as_deref(),
                &format!("rollback-if-current {checkpoint} {turns}"),
            )
            .await?;
            out["checkpoint"] = json!(checkpoint);
            out["turns"] = json!(turns);
            Ok(out)
        }
        "select_model" => {
            let p: SelectModelParams = serde_json::from_value(payload)?;
            let model = p.model.trim();
            ensure!(
                !model.is_empty() && !model.contains(['\r', '\n', '\0']),
                "invalid model identifier"
            );
            let client = ctx.execution_client(p.target.as_deref())?;
            let ctl_id = Uuid::new_v4().to_string();
            client
                .write_ctl_correlated(&ctl_id, &format!("select-model {ctl_id} {model}"))
                .await?;
            Ok(json!({ "ok": true, "ctl_id": ctl_id, "model": model }))
        }
        "set_project_cwd" => {
            let p: SetProjectCwdParams = serde_json::from_value(payload)?;
            let path = validate_ns_path(&p.path)?;
            let client = ctx.execution_client(p.target.as_deref())?;
            let ctl_id = Uuid::new_v4().to_string();
            let inner = format!("project-cwd-v1 {}", json!({ "id": ctl_id, "path": path }));
            client.write_ctl_correlated(&ctl_id, &inner).await?;
            Ok(json!({ "ok": true, "ctl_id": ctl_id, "path": path }))
        }
        "set_trust_posture" => {
            let p: SetTrustPostureParams = serde_json::from_value(payload)?;
            let (requested, label) = parse_confined_posture(&p.posture)?;
            enforce_posture_ceiling(requested, ctx.boot_ceiling)?;
            let mut out =
                write_ctl_ack(ctx, p.target.as_deref(), &format!("trust-posture {label}")).await?;
            out["posture"] = json!(label);
            Ok(out)
        }
        "get_state" => handle_get_state(ctx, payload).await,
        "get_tape" => handle_get_tape(ctx, payload).await,
        "get_action" => handle_get_action(ctx, payload).await,
        "list_processes" => handle_list_processes(ctx).await,
        "memory_recall" => handle_memory_recall(ctx, payload).await,
        "ns_read" => handle_ns_read(ctx, payload).await,
        "ns_ls" => handle_ns_ls(ctx, payload).await,
        other => bail!("unsupported command `{other}`"),
    }
}

async fn handle_submit(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: SubmitParams = serde_json::from_value(payload)?;
    let mode = match params.mode.as_deref().unwrap_or("follow_up") {
        "steer" => InputMode::Steer,
        "follow_up" => InputMode::FollowUp,
        "next_turn" => InputMode::NextTurn,
        other => bail!("unsupported input mode `{other}`; expected steer, follow_up, or next_turn"),
    };
    let intent = match params.intent.as_deref().unwrap_or("agent") {
        "agent" => InputIntent::Agent,
        "force_agent" => InputIntent::ForceAgent,
        "command" => InputIntent::Command,
        other => {
            bail!("unsupported input intent `{other}`; expected agent, force_agent, or command")
        }
    };
    let mut parts: Vec<ContentPart> = Vec::with_capacity(params.images.len());
    for img in params.images {
        match img {
            RpcImageInput::Path(path) => parts.push(load_image_attachment(Path::new(&path))?),
            RpcImageInput::Part(part) => parts.push(part),
        }
    }
    let message = params.message.unwrap_or_default();
    ensure!(
        !message.trim().is_empty() || !parts.is_empty(),
        "`submit` requires non-empty `message` or `images`"
    );

    let client = ctx.execution_client(params.target.as_deref())?;
    let was_idle = read_json_or_none(&client, "machine/ui/activity")
        .await
        .and_then(|v| serde_json::from_value::<UiActivitySnapshot>(v).ok())
        .is_some_and(|act| act.state == UiActivityState::Idle);
    let queue_empty = read_json_or_none(&client, "machine/ui/queue")
        .await
        .and_then(|v| serde_json::from_value::<UiQueueSnapshot>(v).ok())
        .is_some_and(|q| q.active_submission_ids.is_empty() && q.pending_submission_ids.is_empty());

    let submission_id = client
        .submit_input_with_effort(
            intent,
            mode,
            message,
            parts,
            params.response_schema,
            params.reasoning_effort,
        )
        .await?;
    let queue_snap = read_json_or_none(&client, "machine/ui/queue")
        .await
        .and_then(|v| serde_json::from_value::<UiQueueSnapshot>(v).ok());
    let started = mode != InputMode::NextTurn
        && match queue_snap {
            Some(q) if q.pending_submission_ids.contains(&submission_id) => false,
            Some(q) => {
                q.active_submission_ids.contains(&submission_id) || (was_idle && queue_empty)
            }
            None => was_idle && queue_empty,
        };
    let disposition = if started { "started" } else { "queued" };
    Ok(json!({ "disposition": disposition, "submission_id": submission_id }))
}

async fn read_json_or_none(client: &RootAgentClient, rel: &str) -> Option<Value> {
    let bytes = client.read_file(rel).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

async fn read_text_or_json(client: &RootAgentClient, rel: &str) -> Value {
    let Ok(bytes) = client.read_file(rel).await else {
        return Value::Null;
    };
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).trim().to_string()))
}

async fn handle_get_state(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: GetStateParams = serde_json::from_value(payload)?;
    let client = ctx.client(params.target.as_deref())?;
    let status = String::from_utf8(client.read_file("machine/status").await?)
        .context("machine/status is not valid UTF-8")?
        .trim()
        .to_string();
    let mut models = read_text_or_json(&client, "machine/ui/models").await;
    if !params.include_catalog
        && let Some(obj) = models.as_object_mut()
        && let Some(catalog) = obj.remove("catalog")
    {
        let catalog_count = catalog
            .get("models")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        obj.insert("catalog_count".to_string(), json!(catalog_count));
    }
    Ok(json!({
        "target": client.agent_path(),
        "status": status,
        "activity": read_text_or_json(&client, "machine/ui/activity").await,
        "queue": read_text_or_json(&client, "machine/ui/queue").await,
        "usage": read_text_or_json(&client, "machine/ui/usage").await,
        "models": models,
        "plan": read_text_or_json(&client, "machine/ui/plan").await,
        "budget": read_text_or_json(&client, "machine/ui/budget").await,
    }))
}

async fn handle_get_tape(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: GetTapeParams = serde_json::from_value(payload)?;
    let client = ctx.client(params.target.as_deref())?;
    let since_offset = params.since_offset.unwrap_or(0);
    let read = read_bounded_ap_file(
        &ctx.shell,
        &format!("{}/machine/tape", client.agent_path()),
        since_offset,
        params.max_bytes.unwrap_or(DEFAULT_READ_MAX_BYTES),
    )
    .await?;
    let content = String::from_utf8_lossy(&read.bytes).into_owned();
    let entries: Vec<Value> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap_or_else(|_| Value::String(l.to_string())))
        .collect();
    let mut out = json!({
        "target": client.agent_path(),
        "since_offset": since_offset,
        "next_offset": read.next_offset,
        "total_bytes": read.total_bytes,
        "truncated": read.truncated,
        "entries": entries,
    });
    if params.include_raw {
        out["content"] = Value::String(content);
    }
    Ok(out)
}

async fn handle_get_action(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: GetActionParams = serde_json::from_value(payload)?;
    let action_id = params.action_id.trim();
    ensure!(
        !action_id.is_empty() && !action_id.contains(['/', '\\', '\0']) && action_id != "..",
        "invalid `action_id`"
    );
    let client = ctx.client(params.target.as_deref())?;
    let base = format!("actions/{action_id}");
    Ok(json!({
        "target": client.agent_path(),
        "action_id": action_id,
        "name": String::from_utf8_lossy(&client.read_file(&format!("{base}/name")).await?).trim(),
        "status": String::from_utf8_lossy(&client.read_file(&format!("{base}/status")).await?).trim(),
        "output": String::from_utf8_lossy(&client.read_file(&format!("{base}/output")).await?),
        "result": read_text_or_json(&client, &format!("{base}/result")).await,
        "approval": read_text_or_json(&client, &format!("{base}/approval")).await,
    }))
}

async fn cat_trimmed_opt(shell: &Shell, path: &str) -> Option<String> {
    shell
        .cat(path)
        .await
        .ok()
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
}

async fn handle_list_processes(ctx: &RpcContext) -> Result<Value> {
    let proc_entries = ctx
        .shell
        .ls("/proc")
        .await
        .map_err(|c| anyhow::anyhow!("list `/proc` failed: {c:?}"))?;
    let mut procs = Vec::new();
    for entry in proc_entries
        .into_iter()
        .filter(|e| !matches!(e.as_str(), "clone" | "self"))
    {
        let status = cat_trimmed_opt(&ctx.shell, &format!("/proc/{entry}/status")).await;
        let parent = cat_trimmed_opt(&ctx.shell, &format!("/proc/{entry}/parent")).await;
        procs.push(json!({ "pid": entry, "status": status, "parent": parent }));
    }
    let agents = ctx
        .shell
        .ls("/agent")
        .await
        .map_err(|c| anyhow::anyhow!("list `/agent` failed: {c:?}"))?;
    Ok(json!({ "proc": procs, "agent": agents }))
}

async fn handle_memory_recall(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: MemoryRecallParams = serde_json::from_value(payload)?;
    let query = memory_recall_query(&params.query).map_err(anyhow::Error::msg)?;
    let path = format!("/memory/recall/{query}");
    let bytes = ctx
        .shell
        .read_range_bounded(
            &path,
            0,
            None,
            MemorySearchHit::MAX_BYTES,
            std::time::Duration::from_secs(2),
        )
        .await
        .map_err(|code| anyhow::anyhow!("Memory Store recall unavailable: {code}"))?;
    let result = MemorySearchHit::decode(&bytes).map_err(anyhow::Error::msg)?;
    if let Some(first) = result.first() {
        let domain = alan_agent_engine::MemoryDomain::parse(&first.domain)
            .map_err(|_| anyhow::anyhow!("invalid Memory Store domain"))?
            .label();
        ensure!(
            result.iter().all(|hit| hit.domain == domain),
            "expected one mounted Memory Store domain"
        );
    }
    Ok(json!({ "query": query, "path": path, "result": result }))
}

async fn handle_ns_read(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: NsReadParams = serde_json::from_value(payload)?;
    let path = validate_ns_path(&params.path)?;
    let offset = params.offset.unwrap_or(0);
    let read = read_bounded_ap_file(
        &ctx.shell,
        &path,
        offset,
        params.max_bytes.unwrap_or(DEFAULT_READ_MAX_BYTES),
    )
    .await?;
    Ok(json!({
        "path": path,
        "offset": offset,
        "next_offset": read.next_offset,
        "total_bytes": read.total_bytes,
        "truncated": read.truncated,
        "content": String::from_utf8_lossy(&read.bytes),
    }))
}

async fn handle_ns_ls(ctx: &RpcContext, payload: Value) -> Result<Value> {
    let params: NsLsParams = serde_json::from_value(payload)?;
    let path = validate_ns_path(&params.path)?;
    let entries = ctx
        .shell
        .ls_bounded(&path, 1024, 512 * 1024)
        .await
        .map_err(|e| anyhow::anyhow!("list `{path}` failed: {e:?}"))?;
    Ok(json!({ "path": path, "entries": entries }))
}
