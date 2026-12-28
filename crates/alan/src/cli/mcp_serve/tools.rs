//! Coarse-grained MCP tools and `alan://` resource reader.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use alan_agent_engine::TrustPosture;
use alan_agent_protocol::{InputIntent, InputMode, InputSource, ReasoningEffort, UserInputRecord};
use alan_ap::FileKind;
use alan_os_host::{
    EmbedEvent, EmbedEventStream, HostCommandPlane, HostEndpointPaths, LocalAttachment,
    OpenSessionRequest, ReifiedMountHandle, RootAgentClient, SavedProjectGrantStore,
    SessionMountSpec,
};
use alan_service_manager::{
    FileserverMountAccess, RootBindingMode, RootPackageBinding, validate_package_id,
};
use alan_shell::Shell;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cli::rpc::handler::{
    classify_control_error, enforce_posture_ceiling, parse_confined_posture, read_bounded_ap_file,
    resolve_granted_cwd, validate_agent_target, validate_checkpoint_sha256, validate_ns_path,
};
use crate::cli::rpc::{
    OwnedHostHandle, TransportFileServer, boot_owned_host_instance, generated_runtime_dir,
};
use crate::cli::trust::{ResolvedBareTrustOptions, parse_fileserver_cli_spec};

use super::protocol::{EventCollector, WaitAccumulator, scan_wait_events, tool_text_result};
use super::{McpInstance, McpRegistry, stop_instance_arc};

const DEFAULT_WAIT_TIMEOUT_MS: u64 = 120_000;
const CONTROL_ACK_TIMEOUT: Duration = Duration::from_secs(5);
// Compaction is acknowledged after the model finishes summarizing.
fn control_ack_timeout(command: &str) -> Duration {
    if command == "compact" {
        let seconds = alan_agent_engine::runtime::RuntimeConfig::default().llm_request_timeout_secs;
        return Duration::from_secs(seconds) + CONTROL_ACK_TIMEOUT;
    }
    CONTROL_ACK_TIMEOUT
}

const DEFAULT_INSPECT_MAX_BYTES: usize = 64 * 1024;

/// Dispatch one MCP `tools/call` invocation and return an MCP `CallToolResult` JSON object.
pub(crate) async fn dispatch_tool_call(
    registry: &McpRegistry,
    name: &str,
    arguments: Value,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> Value {
    let outcome = match name {
        "alan_start" => tool_start(registry, arguments).await,
        "alan_submit" => tool_submit(registry, arguments).await,
        "alan_wait" => tool_wait(registry, arguments, cancel_rx).await,
        "alan_respond_yield" => tool_respond_yield(registry, arguments).await,
        "alan_control" => tool_control(registry, arguments).await,
        "alan_inspect" => tool_inspect(registry, arguments).await,
        "alan_stop" => tool_stop(registry, arguments).await,
        other => Err(anyhow::anyhow!("unknown MCP tool `{other}`")),
    };
    match outcome {
        Ok(payload) => {
            let is_error = name == "alan_wait"
                && (payload["command_failed"] == true
                    || payload["turn_status"] == "failed"
                    || (payload.get("error").is_some()
                        && payload.get("turn_status").and_then(Value::as_str)
                            != Some("completed")));
            tool_text_result(payload, is_error)
        }
        Err(err) => {
            let msg = format!("{err:#}");
            let classified = classify_control_error(&msg);
            let mut payload = json!({
                "error_code": classified.error_code,
                "error": msg,
            });
            if let Some(remediation) = classified.remediation {
                payload["remediation"] = json!(remediation);
            }
            tool_text_result(payload, true)
        }
    }
}

/// Read an `alan://` MCP resource URI.
pub(crate) async fn read_mcp_resource(
    registry: &McpRegistry,
    uri: &str,
) -> Result<(String, String)> {
    let rest_uri = uri
        .strip_prefix("alan://")
        .context("resource URI must start with `alan://`")?;
    let (host, tail) = rest_uri.split_once('/').unwrap_or((rest_uri, ""));
    let (inst, ns_path) = registry.resolve_for_resource(host, tail)?;
    let valid_path = validate_ns_path(&ns_path)?;
    let stat = inst
        .shell
        .stat(&valid_path)
        .await
        .map_err(|c| anyhow::anyhow!("stat `{valid_path}` failed: {c:?}"))?;
    if stat.qid.kind == FileKind::Dir {
        let entries = inst
            .shell
            .ls_bounded(&valid_path, 1024, 512 * 1024)
            .await
            .map_err(|e| anyhow::anyhow!("list `{valid_path}` failed: {e:?}"))?;
        return Ok(("text/plain".to_string(), entries.join("\n")));
    }
    let read = read_bounded_ap_file(&inst.shell, &valid_path, 0, 512 * 1024).await?;
    let mime = if valid_path.ends_with("/tape") {
        "application/x-ndjson"
    } else if valid_path.contains("/machine/ui/") && !valid_path.ends_with("/events") {
        "application/json"
    } else {
        "text/plain"
    };
    Ok((
        mime.to_string(),
        String::from_utf8_lossy(&read.bytes).into_owned(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanStartArgs {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    grants: Vec<String>,
    #[serde(default)]
    posture: Option<String>,
    #[serde(default)]
    packages: Vec<String>,
    #[serde(default)]
    fileservers: Vec<String>,
    #[serde(default)]
    resume_rollout_id: Option<String>,
    #[serde(default)]
    ephemeral: bool,
    #[serde(default)]
    reify_ro: Option<String>,
    #[serde(default)]
    attach_runtime_dir: Option<String>,
}

async fn tool_start(registry: &McpRegistry, args: Value) -> Result<Value> {
    let mut args: AlanStartArgs = serde_json::from_value(args)?;
    let posture = match args.posture.as_deref() {
        Some(raw) => parse_confined_posture(raw)?.0,
        None => TrustPosture::Governed,
    };
    let instance_id = Uuid::new_v4().to_string();
    let reify_ro = args.reify_ro.take().map(PathBuf::from);
    if let Some(runtime_dir) = args.attach_runtime_dir.take() {
        ensure!(
            args.grants.is_empty()
                && args.packages.is_empty()
                && args.fileservers.is_empty()
                && args.cwd.is_none()
                && args.resume_rollout_id.is_none()
                && !args.ephemeral,
            "`attach_runtime_dir` cannot be combined with owner boot options"
        );
        return registry
            .attach_instance(
                instance_id,
                PathBuf::from(runtime_dir),
                "/agent/root",
                reify_ro,
            )
            .await;
    }

    if !registry.isolated {
        return start_scoped_canonical_session(registry, instance_id, args, posture, reify_ro)
            .await;
    }

    let mut explicit_packages = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let now = chrono::Utc::now();
    for pkg in &args.packages {
        let id = pkg.trim();
        validate_package_id(id)?;
        ensure!(seen.insert(id.to_string()), "duplicate package `{id}`");
        explicit_packages.push(RootPackageBinding {
            package_id: id.to_string(),
            mode: RootBindingMode::Active,
            access: FileserverMountAccess::ReadOnly,
            allow_network: false,
            host_grant_ids: Vec::new(),
            allowed_mounts: Vec::new(),
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            updated_at: now,
        });
    }
    for spec in &args.fileservers {
        let binding = parse_fileserver_cli_spec(spec)?;
        ensure!(
            seen.insert(binding.package_id.clone()),
            "duplicate package/fileserver `{}`",
            binding.package_id
        );
        explicit_packages.push(binding);
    }

    let trust_options = ResolvedBareTrustOptions {
        posture,
        guardian_profile: None,
        smart_profile: None,
        grants: args.grants,
        explicit_packages,
    };
    let runtime_dir = generated_runtime_dir(&std::env::temp_dir())?;
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
    let resume_root = args.resume_rollout_id.is_some();
    let owned: OwnedHostHandle = match boot_owned_host_instance(
        paths.clone(),
        trust_options,
        resume_root,
        args.resume_rollout_id,
        args.ephemeral,
        false,
        args.cwd.map(PathBuf::from),
        reify_ro,
    )
    .await
    {
        Ok(handle) => handle,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&runtime_dir);
            return Err(err);
        }
    };

    let stream = match EmbedEventStream::open(owned.shell.clone(), "/agent/root".to_string()).await
    {
        Ok(stream) => stream,
        Err(err) => {
            let _ = owned.shutdown().await;
            let _ = std::fs::remove_dir_all(&runtime_dir);
            return Err(err);
        }
    };
    let collector = EventCollector::start(stream);
    let reified_str = owned
        .reified_mount
        .as_ref()
        .map(|m| m.mount_point().display().to_string());
    let (boot_id, root_pid) = (owned.boot_id, owned.root_pid);
    let inst = Arc::new(McpInstance {
        runtime_dir: runtime_dir.clone(),
        owned: true,
        supports_input_client: true,
        default_target: "/agent/root".to_string(),
        boot_ceiling: Some(posture),
        shell: owned.shell,
        reified_mount: StdMutex::new(owned.reified_mount),
        host_shutdown: StdMutex::new(owned.shutdown_tx),
        host_task: StdMutex::new(owned.server_task),
        temp_runtime_dir: StdMutex::new(Some(runtime_dir.clone())),
        grant_revisions: Vec::new(),
        scoped_session: StdMutex::new(None),
        collectors: StdMutex::new(HashMap::from([("/agent/root".to_string(), collector)])),
    });
    let attach_cmd = inst.attach_cmd();
    registry.insert(instance_id.clone(), inst);
    let mut out = json!({
        "instance_id": instance_id,
        "boot_id": boot_id.to_string(),
        "runtime_dir": runtime_dir.display().to_string(),
        "socket": paths.socket.display().to_string(),
        "root_pid": root_pid,
        "attach_cmd": attach_cmd,
    });
    if let Some(mount) = reified_str {
        out["reified_mount"] = Value::String(mount);
    }
    Ok(out)
}

async fn start_scoped_canonical_session(
    registry: &McpRegistry,
    instance_id: String,
    args: AlanStartArgs,
    posture: TrustPosture,
    reify_ro: Option<PathBuf>,
) -> Result<Value> {
    ensure!(
        args.packages.is_empty() && args.fileservers.is_empty() && args.resume_rollout_id.is_none(),
        "`packages`, `fileservers`, and `resume_rollout_id` are not supported when attaching to the canonical Alan host; launch `alan mcp-serve --isolated` to boot an isolated host with those options"
    );

    let explicit_cwd = args.cwd.map(PathBuf::from);
    let store = SavedProjectGrantStore::system().ok();
    let (granted_cwd, records) =
        resolve_granted_cwd(store.as_ref(), &args.grants, explicit_cwd.as_deref(), None)?;
    let grant_revisions = records.iter().map(|g| (g.id.clone(), g.revision)).collect();
    let host_mounts = records
        .into_iter()
        .map(|record| SessionMountSpec {
            host_path: record.canonical_path,
            access: record.access,
            saved_grant_id: Some(record.id),
            saved_grant_revision: Some(record.revision),
        })
        .collect();

    let paths = registry.resolve_target_paths()?;
    if paths.probe_live_host()?.is_none() {
        bail!(
            "HOST_NOT_RUNNING: No live canonical Alan host is running at {}. Start Alan.app or run `alan host serve`, or launch `alan mcp-serve --isolated` for an ephemeral instance.",
            paths.socket.display()
        );
    }

    let opened = HostCommandPlane::new(paths.clone())
        .open_session(canonical_open_session_request(
            granted_cwd.map(|cwd| cwd.namespace_path.to_string_lossy().into_owned()),
            posture,
            args.ephemeral,
            host_mounts,
        ))
        .await?;

    let setup = async {
        let target = validate_agent_target(&opened.agent_path)?;
        let attachment = LocalAttachment::new(paths.clone())
            .connect_automation(&target)
            .await?;
        let shell = Shell::new(attachment.root.clone());
        let stream = EmbedEventStream::open(shell.clone(), target.clone()).await?;
        let collector = EventCollector::start(stream);
        let reified_mount = match reify_ro {
            Some(dir) => Some(
                ReifiedMountHandle::mount_at(
                    dir,
                    Arc::new(TransportFileServer(attachment.root.clone())),
                )
                .await?,
            ),
            None => None,
        };
        Ok::<_, anyhow::Error>((
            target,
            shell,
            collector,
            reified_mount,
            attachment.status.supports_input_client(),
        ))
    }
    .await;

    let (target, shell, collector, reified_mount, supports_input_client) = match setup {
        Ok(parts) => parts,
        Err(err) => {
            let _ = HostCommandPlane::new(paths.clone())
                .close_session(opened.pid)
                .await;
            return Err(err);
        }
    };
    let reified_str = reified_mount
        .as_ref()
        .map(|m| m.mount_point().display().to_string());
    let runtime_dir = registry
        .default_runtime_dir
        .clone()
        .or_else(|| {
            std::env::var_os(crate::cli::host::INSTANCE_RUNTIME_DIR_ENV)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| paths.root.clone());
    let inst = Arc::new(McpInstance {
        runtime_dir: runtime_dir.clone(),
        owned: false,
        supports_input_client,
        default_target: target.clone(),
        boot_ceiling: Some(posture),
        shell,
        reified_mount: StdMutex::new(reified_mount),
        host_shutdown: StdMutex::new(None),
        host_task: StdMutex::new(None),
        temp_runtime_dir: StdMutex::new(None),
        grant_revisions,
        scoped_session: StdMutex::new(Some((paths.clone(), opened.pid))),
        collectors: StdMutex::new(HashMap::from([(target.clone(), collector)])),
    });
    let attach_cmd = inst.attach_cmd();
    registry.insert(instance_id.clone(), inst);
    let mut out = json!({
        "instance_id": instance_id,
        "boot_id": opened.boot_id.to_string(),
        "pid": opened.pid,
        "target": target,
        "runtime_dir": runtime_dir.display().to_string(),
        "socket": paths.socket.display().to_string(),
        "attach_cmd": attach_cmd,
    });
    if let Some(mount) = reified_str {
        out["reified_mount"] = Value::String(mount);
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanSubmitArgs {
    instance_id: String,
    prompt: String,
    #[serde(default)]
    goal: Option<crate::cli::goal::Reference>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    intent: Option<String>,
    #[serde(default)]
    response_schema: Option<Value>,
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
}

async fn tool_submit(registry: &McpRegistry, args: Value) -> Result<Value> {
    let args: AlanSubmitArgs = serde_json::from_value(args)?;
    let inst = registry.get(&args.instance_id)?;
    let target = inst.resolve_target(args.target.as_deref())?;
    let collector = inst.ensure_collector(&target).await?;
    let mode = match args.mode.as_deref().unwrap_or("follow_up") {
        "steer" => InputMode::Steer,
        "follow_up" => InputMode::FollowUp,
        "next_turn" => InputMode::NextTurn,
        other => bail!("unsupported mode `{other}`"),
    };
    let intent = match args.intent.as_deref().unwrap_or("agent") {
        "agent" => InputIntent::Agent,
        "force_agent" => InputIntent::ForceAgent,
        "command" => InputIntent::Command,
        other => bail!("unsupported intent `{other}`"),
    };
    // Serialize admission with the wait cursor until its evidence binding is installed.
    let _cursor = args
        .goal
        .as_ref()
        .map(|_| collector.wait.try_lock())
        .transpose()
        .context("finish the active wait before submitting a goal")?;
    let prompt = if let Some(goal) = &args.goal {
        ensure!(
            target == inst.default_target
                && matches!(intent, InputIntent::ForceAgent)
                && matches!(mode, InputMode::FollowUp)
                && !inst.grant_revisions.is_empty(),
            "GOAL_SCOPE: use force_agent follow_up on the granted canonical target"
        );
        goal.attach(&inst.grant_revisions, &args.prompt)?
    } else {
        args.prompt
    };
    let client = RootAgentClient::new(inst.shell.clone(), target.clone());
    let mut record =
        UserInputRecord::new(intent, mode, prompt).with_reasoning_effort(args.reasoning_effort);
    record.response_schema = args.response_schema;
    if inst.supports_input_client {
        record.input_source = Some(InputSource::ExternalAgent);
        record.input_client = registry.client.get().copied().flatten();
    }
    client.submit_record(&record).await?;
    let submission_id = record.submission_id;
    collector.record_submission(submission_id.clone());
    if let Some(goal) = args.goal {
        collector
            .buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .goals
            .insert(submission_id.clone(), goal);
    }
    Ok(json!({ "submission_id": submission_id, "target": target }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanWaitArgs {
    instance_id: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

async fn tool_wait(
    registry: &McpRegistry,
    args: Value,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<Value> {
    let args: AlanWaitArgs = serde_json::from_value(args)?;
    let inst = registry.get(&args.instance_id)?;
    let target = inst.resolve_target(args.target.as_deref())?;
    let until = args.until.as_deref().unwrap_or("settled");
    ensure!(
        matches!(until, "settled" | "yield" | "turn_finished"),
        "unsupported `until` value `{until}`"
    );
    let collector = inst.ensure_collector(&target).await?;
    let deadline = tokio::time::Instant::now()
        + Duration::from_millis(args.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS));
    let mut acc = collector
        .wait
        .try_lock()
        .context("another wait is active for this target")?;
    acc.stop_reason = None;
    loop {
        if *cancel_rx.borrow() {
            acc.stop_reason = Some("cancelled");
            break;
        }
        let notified = collector.notify.notified();
        let matched = {
            let mut guard = collector
                .buffer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            scan_wait_events(&mut guard, until, &mut acc)
        };
        if matched {
            if acc.stop_reason == Some("yield") {
                let req_ids: Vec<String> = acc.pending_yields.keys().cloned().collect();
                let mut still_pending = Vec::new();
                for req_id in req_ids {
                    let path = format!("{target}/requests/{req_id}/status");
                    let is_pending = inst
                        .shell
                        .cat(&path)
                        .await
                        .ok()
                        .and_then(|b| String::from_utf8(b).ok())
                        .is_some_and(|s| s.trim() == "pending");
                    if is_pending {
                        still_pending.push(req_id);
                    }
                }
                acc.pending_yields.retain(|k, _| still_pending.contains(k));
                if acc.pending_yields.is_empty() {
                    acc.stop_reason = None;
                    continue;
                }
            }
            break;
        }
        tokio::select! {
            biased;
            res = cancel_rx.changed() => {
                if res.is_err() || *cancel_rx.borrow() {
                    acc.stop_reason = Some("cancelled");
                    break;
                }
            }
            wait_res = tokio::time::timeout_at(deadline, notified) => {
                if wait_res.is_err() {
                    acc.stop_reason = Some("timeout");
                    break;
                }
            }
        }
    }
    // Action events can arrive ahead of the preceding turn's completion.
    // Leave later command calls with this target's cursor for the next wait.
    let mut next = WaitAccumulator::default();
    if acc.submission_id.is_some() && acc.stop_reason == Some("turn_finished") {
        let buffer = collector
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        next.actions.extend(acc.actions.extract_if(.., |_, action| {
            let owner = action["submission_id"]
                .as_str()
                .or_else(|| action["call_id"].as_str());
            owner.is_some_and(|id| buffer.pending_submissions.iter().any(|p| p == id))
        }));
    }
    let mut out = json!({
        "status": acc.stop_reason.unwrap_or("timeout"),
        "answer": acc.answer,
        "actions": acc.actions.values().collect::<Vec<_>>(),
        "pending_yields": acc.pending_yields.values().collect::<Vec<_>>(),
        "usage": acc.usage,
        "attach_cmd": inst.attach_cmd(),
    });
    if let Some(turn_status) = acc.turn_status {
        out["turn_status"] = serde_json::to_value(turn_status)?;
    }
    if let Some(id) = &acc.submission_id {
        out["submission_id"] = json!(id);
        // Explicit commands use their submission ID as the Action call ID.
        if let Some(action) = acc.actions.values().find(|a| a["call_id"] == id.as_str()) {
            out["command_failed"] = json!(action["status"] != "completed");
        }
    }
    if let Some(goal) = &acc.goal
        && acc.turn_status == Some(alan_agent_protocol::UiInputStatus::Completed)
        && acc.stop_reason == Some("turn_finished")
        && acc.error.is_none()
    {
        out["artifact_check"] = goal.assess().await;
    }
    if let Some(error) = &acc.error {
        out["error"] = json!(error);
    }
    if !matches!(acc.stop_reason, Some("timeout" | "cancelled")) {
        *acc = next;
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanRespondYieldArgs {
    instance_id: String,
    request_id: String,
    response: Value,
    #[serde(default)]
    target: Option<String>,
}

async fn tool_respond_yield(registry: &McpRegistry, args: Value) -> Result<Value> {
    let args: AlanRespondYieldArgs = serde_json::from_value(args)?;
    ensure!(
        !args.request_id.trim().is_empty() && !args.request_id.contains(['/', '\0']),
        "invalid `request_id`"
    );
    let inst = registry.get(&args.instance_id)?;
    let target = inst.resolve_target(args.target.as_deref())?;
    let encoded = match &args.response {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other)?,
    };
    RootAgentClient::new(inst.shell.clone(), target)
        .respond_request(&args.request_id, &encoded)
        .await?;
    Ok(json!({ "ok": true, "request_id": args.request_id }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanControlArgs {
    instance_id: String,
    verb: String,
    #[serde(default)]
    args: Option<Value>,
    #[serde(default)]
    target: Option<String>,
}

fn build_ctl_command(
    verb: &str,
    args: Option<&Value>,
    ctl_id: &str,
    ceiling: Option<TrustPosture>,
) -> Result<String> {
    let verb_trim = verb.trim();
    if verb_trim.contains("unsafe-host-account")
        || verb_trim.contains("unsafe_host_account")
        || verb_trim.contains("host_account_trusted")
    {
        bail!("`unsafe-host-account` is forbidden via runtime MCP control");
    }
    if let Some(raw_posture) = verb_trim.strip_prefix("trust-posture ") {
        let (requested, label) = parse_confined_posture(raw_posture)?;
        enforce_posture_ceiling(requested, ceiling)?;
        return Ok(format!("trust-posture {label}"));
    }
    match verb_trim {
        "compact" => Ok("compact".to_string()),
        "interrupt" => {
            match args.and_then(|v| v.as_str().or_else(|| v.get("submission_id")?.as_str())) {
                Some(id) => Ok(format!("queue-v1 interrupt {id}")),
                None => Ok("interrupt".to_string()),
            }
        }
        "clear_queue" | "queue_discard" => Ok("queue-v1 discard".to_string()),
        "continue_queue" | "queue_continue" => Ok("queue-v1 continue".to_string()),
        "reset_session" | "reset-session" => Ok("reset-session".to_string()),
        "rollback" => {
            let turns = match args {
                None => 1,
                Some(Value::Object(map)) => match map.get("turns") {
                    None => 1,
                    Some(v) => parse_positive_u32_turns(v)?,
                },
                Some(v) => parse_positive_u32_turns(v)?,
            };
            Ok(format!("rollback {turns}"))
        }
        "rollback_if_current" | "rollback-if-current" => {
            let map = args
                .and_then(Value::as_object)
                .context("`rollback_if_current` requires object `args` with `checkpoint`")?;
            let checkpoint = map
                .get("checkpoint")
                .and_then(Value::as_str)
                .context("`rollback_if_current` requires `args.checkpoint` (`sha256:<64 hex>`)")?;
            let checkpoint = validate_checkpoint_sha256(checkpoint)?;
            let turns = match map.get("turns") {
                None => 1,
                Some(v) => parse_positive_u32_turns(v)?,
            };
            Ok(format!("rollback-if-current {checkpoint} {turns}"))
        }
        "select_model" | "select-model" => {
            let model = args
                .and_then(|v| v.as_str().or_else(|| v.get("model")?.as_str()))
                .map(str::trim)
                .filter(|m| !m.is_empty() && !m.contains(['\r', '\n', '\0']))
                .context("`select_model` requires non-empty `args.model`")?;
            Ok(format!("select-model {ctl_id} {model}"))
        }
        "set_project_cwd" | "project_cwd" | "project-cwd" => {
            let path = args
                .and_then(|v| v.as_str().or_else(|| v.get("path")?.as_str()))
                .context("`set_project_cwd` requires `args.path`")?;
            Ok(format!(
                "project-cwd-v1 {}",
                json!({ "id": ctl_id, "path": validate_ns_path(path)? })
            ))
        }
        "set_trust_posture" | "trust_posture" | "trust-posture" => {
            let raw = args
                .and_then(|v| v.as_str().or_else(|| v.get("posture")?.as_str()))
                .context("`set_trust_posture` requires `args.posture`")?;
            let (requested, label) = parse_confined_posture(raw)?;
            enforce_posture_ceiling(requested, ceiling)?;
            Ok(format!("trust-posture {label}"))
        }
        other => bail!("unsupported control verb `{other}`"),
    }
}

fn parse_positive_u32_turns(val: &Value) -> Result<u32> {
    val.as_u64()
        .filter(|&n| n >= 1)
        .and_then(|n| u32::try_from(n).ok())
        .with_context(|| {
            format!(
                "invalid `turns` `{val}`; expected an integer between 1 and {}",
                u32::MAX
            )
        })
}

async fn tool_control(registry: &McpRegistry, raw_args: Value) -> Result<Value> {
    let args: AlanControlArgs = serde_json::from_value(raw_args)?;
    let inst = registry.get(&args.instance_id)?;
    let target = inst.resolve_target(args.target.as_deref())?;
    if args.verb == "progress" {
        return inst.report_progress(&target, args.args.as_ref()).await;
    }
    let ctl_id = Uuid::new_v4().to_string();
    let command = build_ctl_command(&args.verb, args.args.as_ref(), &ctl_id, inst.boot_ceiling)?;
    let collector = inst.ensure_collector(&target).await?;
    let wait_guard = collector.register_control_wait();
    RootAgentClient::new(inst.shell.clone(), target)
        .write_ctl_correlated(&ctl_id, &command)
        .await?;

    let deadline = tokio::time::Instant::now() + control_ack_timeout(&command);
    loop {
        let notified = collector.notify.notified();
        {
            let guard = collector
                .buffer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let skip = wait_guard.start_seq.saturating_sub(guard.base_seq);
            if let Some((ok, detail)) = guard.events.iter().skip(skip).find_map(|ev| match ev {
                EmbedEvent::ControlResult { id, ok, detail, .. } if id == &ctl_id => {
                    Some((*ok, detail.clone()))
                }
                _ => None,
            }) {
                return Ok(json!({ "ok": ok, "id": ctl_id, "detail": detail }));
            }
            if guard.closed {
                return Ok(json!({ "ok": false, "id": ctl_id, "detail": "event stream closed" }));
            }
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return Ok(
                json!({ "ok": false, "id": ctl_id, "detail": "timed out waiting for ControlResult" }),
            );
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanInspectArgs {
    instance_id: String,
    path: String,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

async fn tool_inspect(registry: &McpRegistry, args: Value) -> Result<Value> {
    let args: AlanInspectArgs = serde_json::from_value(args)?;
    let inst = registry.get(&args.instance_id)?;
    let valid_path = validate_ns_path(&args.path)?;
    let stat = inst
        .shell
        .stat(&valid_path)
        .await
        .map_err(|c| anyhow::anyhow!("stat `{valid_path}` failed: {c:?}"))?;
    if stat.qid.kind == FileKind::Dir {
        let entries = inst
            .shell
            .ls_bounded(&valid_path, 1024, 512 * 1024)
            .await
            .map_err(|e| anyhow::anyhow!("list `{valid_path}` failed: {e:?}"))?;
        return Ok(json!({ "path": valid_path, "kind": "dir", "entries": entries }));
    }
    let offset = args.offset.unwrap_or(0);
    let read = read_bounded_ap_file(
        &inst.shell,
        &valid_path,
        offset,
        args.max_bytes.unwrap_or(DEFAULT_INSPECT_MAX_BYTES),
    )
    .await?;
    Ok(json!({
        "path": valid_path,
        "writable": stat.writable,
        "kind": if read.kind == FileKind::Stream { "stream" } else { "file" },
        "offset": offset,
        "next_offset": read.next_offset,
        "total_bytes": read.total_bytes,
        "truncated": read.truncated,
        "content": String::from_utf8_lossy(&read.bytes),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlanStopArgs {
    instance_id: String,
}

async fn tool_stop(registry: &McpRegistry, args: Value) -> Result<Value> {
    let args: AlanStopArgs = serde_json::from_value(args)?;
    let inst = registry
        .remove(&args.instance_id)
        .with_context(|| format!("unknown `instance_id`: `{}`", args.instance_id))?;
    stop_instance_arc(inst).await?;
    Ok(json!({ "stopped": true }))
}

fn canonical_open_session_request(
    cwd: Option<String>,
    posture: TrustPosture,
    ephemeral: bool,
    host_mounts: Vec<SessionMountSpec>,
) -> OpenSessionRequest {
    OpenSessionRequest {
        cwd,
        trust_posture: Some(posture),
        llm_connection: None,
        ephemeral_rollout: Some(ephemeral),
        host_mounts,
        // MCP automation sessions are always externally triggered so JIT
        // workstation leases cannot auto-approve without human confirmation.
        external_trigger: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_allows_a_model_request_without_delaying_interrupts() {
        assert_eq!(control_ack_timeout("interrupt"), CONTROL_ACK_TIMEOUT);
        assert!(control_ack_timeout("compact") > CONTROL_ACK_TIMEOUT);
    }

    #[test]
    fn build_ctl_command_supports_rollback_if_current_and_rejects_bad_checkpoint() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let cmd = build_ctl_command(
            "rollback_if_current",
            Some(&json!({ "checkpoint": hash, "turns": 2 })),
            "ctl-1",
            None,
        )
        .unwrap();
        assert_eq!(cmd, format!("rollback-if-current {hash} 2"));

        let default_turns = build_ctl_command(
            "rollback_if_current",
            Some(&json!({ "checkpoint": hash })),
            "ctl-2",
            None,
        )
        .unwrap();
        assert_eq!(default_turns, format!("rollback-if-current {hash} 1"));

        let bad = build_ctl_command(
            "rollback_if_current",
            Some(&json!({ "checkpoint": "sha256:nothex" })),
            "ctl-3",
            None,
        )
        .unwrap_err();
        assert_eq!(
            classify_control_error(&format!("{bad:#}")).error_code,
            "INVALID_ARGUMENT"
        );

        for invalid_turns in [json!(-1), json!(0), json!(1.5), json!("2"), json!(u64::MAX)] {
            let err = build_ctl_command(
                "rollback_if_current",
                Some(&json!({ "checkpoint": hash, "turns": invalid_turns })),
                "ctl-4",
                None,
            )
            .unwrap_err();
            assert_eq!(
                classify_control_error(&format!("{err:#}")).error_code,
                "INVALID_ARGUMENT"
            );
        }
    }

    #[tokio::test]
    async fn dispatch_tool_call_emits_structured_error_code_and_remediation() {
        let registry = McpRegistry::new();
        let (_tx, rx) = tokio::sync::watch::channel(false);

        let unknown = dispatch_tool_call(&registry, "nope_tool", json!({}), rx.clone()).await;
        assert_eq!(unknown["isError"], true);
        let text = unknown["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains('\n'));
        let payload: Value = serde_json::from_str(text).unwrap();
        assert_eq!(payload["error_code"], "UNKNOWN_COMMAND");
        assert!(payload["remediation"].as_str().is_some());

        let bad_posture = dispatch_tool_call(
            &registry,
            "alan_start",
            json!({ "posture": "unsafe-host-account" }),
            rx.clone(),
        )
        .await;
        let payload: Value =
            serde_json::from_str(bad_posture["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["error_code"], "POSTURE_FORBIDDEN");
        assert!(payload["remediation"].as_str().is_some());

        let missing_inst = dispatch_tool_call(
            &registry,
            "alan_stop",
            json!({ "instance_id": "missing" }),
            rx,
        )
        .await;
        let payload: Value =
            serde_json::from_str(missing_inst["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["error_code"], "UNKNOWN_INSTANCE");
        assert!(payload["remediation"].as_str().is_some());
    }

    #[test]
    fn canonical_mcp_open_session_request_always_sets_external_trigger() {
        let req = canonical_open_session_request(
            Some("/mnt/project".to_string()),
            TrustPosture::Governed,
            true,
            Vec::new(),
        );
        assert!(
            req.external_trigger,
            "MCP automation sessions must default to external_trigger: true"
        );
    }
}
