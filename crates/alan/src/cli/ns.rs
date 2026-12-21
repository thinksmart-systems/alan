//! File-native `aP` namespace CLI (`alan ns <subcommand>`).
//!
//! Operates strictly over `LocalAttachment::connect()` (`AgentActorView::Client`)
//! against the live instance selected by `--runtime-dir` or `ALAN_INSTANCE_RUNTIME_DIR`.

use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use alan_agent_protocol::{InputIntent, InputMode, UiInputStatus};
use alan_os_host::{EmbedEvent, EmbedEventStream, LocalAttachment, RootAgentClient};
use alan_shell::Shell;
use anyhow::{Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Arguments for `alan ns`.
#[derive(Args, Debug, Clone)]
pub struct NsArgs {
    /// Runtime directory of the live Alan instance (overrides `ALAN_INSTANCE_RUNTIME_DIR`).
    #[arg(long = "runtime-dir", value_name = "PATH", global = true)]
    pub runtime_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub action: NsAction,
}

/// Supported `alan ns` file-native subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum NsAction {
    /// List directory entries at an `aP` namespace path.
    Ls {
        /// Absolute namespace directory path (e.g. `/agent/root`, `/proc`, `/mnt`).
        path: String,
    },
    /// Read a finite snapshot from an `aP` namespace file.
    Cat {
        /// Absolute namespace file path.
        path: String,
        /// Starting byte offset.
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Maximum number of bytes to emit.
        #[arg(long = "max-bytes")]
        max_bytes: Option<usize>,
    },
    /// Read or follow a namespace stream file.
    Tail {
        /// Absolute namespace stream or file path.
        path: String,
        /// Starting byte offset.
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Keep following appended bytes until EOF or interrupt.
        #[arg(long)]
        follow: bool,
    },
    /// Queue a single v1 MCP file request from stdin. Read events for completion.
    McpCall { server: String },
    /// Write stdin bytes to a client-writable `aP` path (commit-on-clunk).
    Write {
        /// Absolute namespace file path.
        path: String,
    },
    /// Submit a structured `UserInputRecord` to `<target>/io/input`.
    Submit {
        /// Target Agent Process path.
        #[arg(long, value_name = "PATH", default_value = "/agent/root")]
        target: String,
        /// Scheduling mode for this input.
        #[arg(long, value_enum, default_value_t = NsInputMode::FollowUp)]
        mode: NsInputMode,
        /// Input intent (`agent` or `command`).
        #[arg(long, value_enum, default_value_t = NsInputIntent::Agent)]
        intent: NsInputIntent,
        /// Optional JSON Schema (inline JSON, `@path`, or file path) constraining the turn.
        #[arg(long, value_name = "PATH_OR_JSON")]
        schema: Option<String>,
        /// Optional local image attachment path(s).
        #[arg(long = "image", value_name = "PATH")]
        images: Vec<PathBuf>,
        /// Wait for `TurnFinished`, `AgentSettled`, or `PendingRequest` via `EmbedEventStream`.
        #[arg(long)]
        wait: bool,
        /// Emit structured JSON output instead of plain text.
        #[arg(long)]
        json: bool,
        /// Optional prompt text (reads from stdin when omitted).
        #[arg(value_name = "PROMPT")]
        prompt: Option<String>,
    },
    /// Write a response payload to `<target>/requests/<request_id>/response`.
    Respond {
        /// Target Agent Process path.
        #[arg(long, value_name = "PATH", default_value = "/agent/root")]
        target: String,
        /// Pending yield request id under `<target>/requests/`.
        request_id: String,
        /// Response body (reads from stdin when omitted).
        response: Option<String>,
    },
    /// Write a control command to `<target>/machine/ctl` (optionally waiting via `ctl-v1`).
    Ctl {
        /// Target Agent Process path.
        #[arg(long, value_name = "PATH", default_value = "/agent/root")]
        target: String,
        /// Wrap in `ctl-v1` and wait for correlated `ControlResult`.
        #[arg(long)]
        wait: bool,
        /// Emit structured JSON output for `--wait`.
        #[arg(long)]
        json: bool,
        /// Raw `machine/ctl` command tokens.
        #[arg(required = true, num_args = 1.., value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// Mount the attached live `aP` namespace read-only in macOS Finder until interrupted or stdin closes.
    Reify {
        /// Local mount directory path (created if missing; unmounted cleanly on exit).
        #[arg(long = "mount-dir", value_name = "PATH")]
        mount_dir: PathBuf,
    },
    /// Read live read-only telemetry from `/mnt/metrics` (`summary.json`, `workstreams/<name>.json`, or `events`).
    Metrics {
        /// Optional workstream name (reads `/mnt/metrics/workstreams/<name>.json` instead of `summary.json`).
        #[arg(long, value_name = "NAME")]
        workstream: Option<String>,
        /// Follow live NDJSON telemetry events from `/mnt/metrics/events`.
        #[arg(long, conflicts_with = "workstream")]
        follow: bool,
    },
}

/// CLI value enum for `InputMode`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum NsInputMode {
    #[value(name = "follow-up", alias = "follow_up")]
    FollowUp,
    #[value(name = "steer")]
    Steer,
    #[value(name = "next-turn", alias = "next_turn")]
    NextTurn,
}

impl From<NsInputMode> for InputMode {
    fn from(value: NsInputMode) -> Self {
        match value {
            NsInputMode::FollowUp => Self::FollowUp,
            NsInputMode::Steer => Self::Steer,
            NsInputMode::NextTurn => Self::NextTurn,
        }
    }
}

/// CLI value enum for `InputIntent`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum NsInputIntent {
    Agent,
    Command,
}

impl From<NsInputIntent> for InputIntent {
    fn from(value: NsInputIntent) -> Self {
        match value {
            NsInputIntent::Agent => Self::Agent,
            NsInputIntent::Command => Self::Command,
        }
    }
}

/// Parse a `--schema <PATH_OR_JSON>` flag (supports inline JSON, `@path`, or an existing file path)
/// and validate it against the engine's `response_schema` rules.
pub fn parse_response_schema_arg(raw: &str) -> Result<serde_json::Value> {
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "`--schema` must not be empty");
    let schema: serde_json::Value = if let Some(path_str) = trimmed.strip_prefix('@') {
        let path = Path::new(path_str.trim());
        anyhow::ensure!(
            !path.as_os_str().is_empty(),
            "`--schema @` requires a file path"
        );
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("read `--schema` file `{}`", path.display()))?;
        serde_json::from_str(&content)
            .with_context(|| format!("parse `--schema` JSON file `{}`", path.display()))?
    } else if trimmed.starts_with('{') || trimmed.starts_with('[') {
        serde_json::from_str(trimmed).context("parse inline `--schema` JSON")?
    } else if Path::new(trimmed).is_file() {
        let content = std::fs::read_to_string(trimmed)
            .with_context(|| format!("read `--schema` file `{trimmed}`"))?;
        serde_json::from_str(&content)
            .with_context(|| format!("parse `--schema` JSON file `{trimmed}`"))?
    } else {
        serde_json::from_str(trimmed).with_context(|| {
            format!("parse `--schema` as inline JSON or readable file path `{trimmed}`")
        })?
    };
    alan_agent_engine::validate_response_schema(&schema)
        .context("validate `--schema` as JSON Schema")?;
    Ok(schema)
}

fn validate_namespace_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    anyhow::ensure!(
        trimmed.starts_with('/'),
        "namespace path must be absolute (starting with `/`): `{trimmed}`"
    );
    anyhow::ensure!(
        !trimmed.chars().any(|c| c == '\0'),
        "namespace path contains NUL byte"
    );
    Ok(trimmed.to_string())
}

fn validate_target_agent(raw: &str) -> Result<String> {
    let path = validate_namespace_path(raw)?;
    let normalized = if path == "/" {
        anyhow::bail!("`--target` must name an Agent Process path such as `/agent/root`");
    } else {
        path.trim_end_matches('/').to_string()
    };
    Ok(normalized)
}

fn read_all_stdin_bytes() -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    std::io::stdin()
        .read_to_end(&mut buf)
        .context("read stdin bytes")?;
    Ok(buf)
}

fn read_all_stdin_utf8(context_label: &str) -> Result<String> {
    let bytes = read_all_stdin_bytes()?;
    String::from_utf8(bytes).with_context(|| format!("{context_label} stdin is not valid UTF-8"))
}

/// Convert an [`EmbedEvent`] to a structured JSON object.
pub(crate) fn embed_event_to_json(event: &EmbedEvent) -> serde_json::Value {
    match event {
        EmbedEvent::TextDelta {
            submission_id,
            chunk,
            is_final,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_TEXT_DELTA,
            "submission_id": submission_id,
            "chunk": chunk,
            "is_final": is_final,
        }),
        EmbedEvent::ThinkingDelta {
            submission_id,
            chunk,
            is_final,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_THINKING_DELTA,
            "submission_id": submission_id,
            "chunk": chunk,
            "is_final": is_final,
        }),
        EmbedEvent::ToolStarted {
            action_path,
            submission_id,
            call_id,
            name,
            title,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_TOOL_START,
            "action_path": action_path,
            "submission_id": submission_id,
            "call_id": call_id,
            "name": name,
            "title": title,
        }),
        EmbedEvent::ToolProgress { call_id, preview } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_TOOL_PROGRESS,
            "call_id": call_id,
            "preview": preview,
        }),
        EmbedEvent::ToolFinished {
            submission_id,
            call_id,
            name,
            status,
            preview,
            action_path,
            preview_truncated,
            exit_code,
            presentation_truncated,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_TOOL_END,
            "submission_id": submission_id,
            "action_path": action_path,
            "preview_truncated": preview_truncated,
            "exit_code": exit_code,
            "presentation_truncated": presentation_truncated,
            "call_id": call_id,
            "name": name,
            "status": status,
            "preview": preview,
        }),
        EmbedEvent::PendingRequest {
            request_id,
            kind,
            title,
            prompt,
            options,
            default_option,
            questions,
            capability,
            reason,
            presentation,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_YIELD_REQUESTED,
            "request_id": request_id,
            "kind": kind,
            "title": title,
            "prompt": prompt,
            "options": options,
            "default_option": default_option,
            "questions": questions,
            "capability": capability,
            "reason": reason,
            "presentation": presentation,
        }),
        EmbedEvent::YieldResolved { request_id, status } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_YIELD_RESOLVED,
            "request_id": request_id,
            "status": status,
        }),
        EmbedEvent::Usage {
            submission_id,
            usage,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_USAGE,
            "submission_id": submission_id,
            "usage": usage,
        }),
        EmbedEvent::Error {
            message,
            recoverable,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_ERROR,
            "error_code": alan_agent_protocol::stream_schema::runtime_error_code(*recoverable),
            "message": message,
            "recoverable": recoverable,
        }),
        EmbedEvent::TurnFinished {
            submission_id,
            status,
            error,
        } => serde_json::json!({
            "type": alan_agent_protocol::stream_schema::EVENT_TURN_FINISHED,
            "submission_id": submission_id,
            "status": status,
            "error": error,
        }),
        EmbedEvent::AgentSettled {
            quiesced,
            active_children,
            pending_requests,
        } => serde_json::json!({
            "type": "agent_settled",
            "quiesced": quiesced,
            "active_children": active_children,
            "pending_requests": pending_requests,
        }),
        EmbedEvent::ControlResult {
            id,
            command,
            ok,
            detail,
        } => serde_json::json!({
            "type": "control_result",
            "id": id,
            "command": command,
            "ok": ok,
            "detail": detail,
        }),
    }
}

/// Execute `alan ns ...`.
pub async fn run(args: NsArgs) -> Result<()> {
    let paths = super::attach::resolve_runtime_paths(args.runtime_dir.as_deref())?;
    let attached = LocalAttachment::new(paths).connect().await?;
    if let NsAction::Reify { mount_dir } = args.action {
        return run_reify(attached.root, mount_dir).await;
    }
    let shell = Shell::new(attached.root);

    let stdin_bytes = match &args.action {
        NsAction::McpCall { .. } => {
            let mut bytes = Vec::new();
            std::io::stdin().take(65537).read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= 65536, "MCP request exceeds 64 KiB");
            Some(bytes)
        }
        NsAction::Write { .. } => Some(read_all_stdin_bytes()?),
        NsAction::Submit { prompt: None, .. } => {
            Some(read_all_stdin_utf8("`alan ns submit`")?.into_bytes())
        }
        NsAction::Respond { response: None, .. } => Some(read_all_stdin_bytes()?),
        _ => None,
    };

    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .context("listen for SIGINT")?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("listen for SIGTERM")?;

    let mut stdout = tokio::io::stdout();
    run_with_shell(&shell, args.action, stdin_bytes, &mut stdout, async {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
    .await
}

async fn run_reify(root: alan_ap::InProcessTransport, mount_dir: PathBuf) -> Result<()> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (root, mount_dir);
        anyhow::bail!("`alan ns reify` is only supported on macOS");
    }
    #[cfg(target_os = "macos")]
    {
        std::fs::create_dir_all(&mount_dir)
            .with_context(|| format!("create mount dir `{}`", mount_dir.display()))?;
        let file_server: std::sync::Arc<dyn alan_ap::FileServer> =
            std::sync::Arc::new(super::rpc::TransportFileServer(root));
        let handle = alan_os_host::ReifiedMountHandle::mount_at(mount_dir, file_server).await?;
        let ready = serde_json::json!({
            "type": "reify_ready",
            "mount_point": handle.mount_point().display().to_string(),
        });
        println!("{ready}");
        std::io::stdout().flush()?;

        let (stdin_tx, stdin_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("alan-ns-reify-stdin".to_string())
            .spawn(move || {
                let mut buf = [0u8; 64];
                while let Ok(n) = std::io::stdin().read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                }
                let _ = stdin_tx.send(());
            })
            .ok();

        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
                .context("listen for SIGINT")?;
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("listen for SIGTERM")?;
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = stdin_rx => {}
        }
        handle.unmount().await?;
        Ok(())
    }
}

pub(crate) async fn run_with_shell<W, S>(
    shell: &Shell,
    action: NsAction,
    stdin_bytes: Option<Vec<u8>>,
    out: &mut W,
    shutdown: S,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
    S: Future<Output = ()>,
{
    tokio::pin!(shutdown);
    match action {
        NsAction::Ls { path } => {
            let path = validate_namespace_path(&path)?;
            let entries = shell
                .ls(&path)
                .await
                .map_err(|code| anyhow::anyhow!("ls `{path}` failed: {code:?}"))?;
            for entry in entries {
                out.write_all(entry.as_bytes()).await?;
                out.write_all(b"\n").await?;
            }
            out.flush().await?;
            Ok(())
        }
        NsAction::Cat {
            path,
            offset,
            max_bytes,
        } => {
            let path = validate_namespace_path(&path)?;
            let bytes = shell
                .cat(&path)
                .await
                .map_err(|code| anyhow::anyhow!("cat `{path}` failed: {code:?}"))?;
            let slice = slice_bytes(&bytes, offset, max_bytes);
            out.write_all(slice).await?;
            out.flush().await?;
            Ok(())
        }
        NsAction::Tail {
            path,
            offset,
            follow,
        } => {
            let path = validate_namespace_path(&path)?;
            if !follow {
                let bytes = shell
                    .cat(&path)
                    .await
                    .map_err(|code| anyhow::anyhow!("tail `{path}` failed: {code:?}"))?;
                let slice = slice_bytes(&bytes, offset, None);
                out.write_all(slice).await?;
                out.flush().await?;
                return Ok(());
            }
            let mut tail = shell
                .tail_from(&path, offset)
                .await
                .map_err(|code| anyhow::anyhow!("tail `{path}` failed: {code:?}"))?;
            let result = loop {
                tokio::select! {
                    _ = &mut shutdown => break Ok(()),
                    chunk = tail.read(4096) => {
                        match chunk {
                            Ok(bytes) if bytes.is_empty() => break Ok(()),
                            Ok(bytes) => {
                                out.write_all(&bytes).await?;
                                out.flush().await?;
                            }
                            Err(code) => break Err(anyhow::anyhow!("tail `{path}` read failed: {code:?}")),
                        }
                    }
                }
            };
            let _ = tail.close().await;
            result
        }
        NsAction::McpCall { server } => {
            alan_service_manager::validate_package_id(&server)?;
            let path = format!("/mnt/mcp/{server}/call");
            shell
                .write(&path, &stdin_bytes.unwrap_or_default())
                .await
                .map_err(|code| anyhow::anyhow!("MCP submission failed: {code:?}"))?;
            Ok(())
        }
        NsAction::Write { path } => {
            let path = validate_namespace_path(&path)?;
            let bytes = stdin_bytes.unwrap_or_default();
            shell
                .write(&path, &bytes)
                .await
                .map_err(|code| anyhow::anyhow!("write `{path}` failed: {code:?}"))?;
            Ok(())
        }
        NsAction::Submit {
            target,
            mode,
            intent,
            schema,
            images,
            wait,
            json,
            prompt,
        } => {
            let target = validate_target_agent(&target)?;
            let prompt_text = match prompt {
                Some(p) => p,
                None => String::from_utf8(stdin_bytes.unwrap_or_default())
                    .context("prompt from stdin is not valid UTF-8")?,
            };
            let response_schema = schema
                .as_deref()
                .map(parse_response_schema_arg)
                .transpose()?;
            let parts = super::attachments::collect_cli_image_attachments(
                Some(&prompt_text),
                None,
                &images,
            )?;
            anyhow::ensure!(
                !prompt_text.trim().is_empty() || !parts.is_empty(),
                "`alan ns submit` requires non-empty prompt text or `--image`"
            );

            let client = RootAgentClient::new(shell.clone(), target.clone());
            let mut stream = if wait {
                Some(client.event_stream().await?)
            } else {
                None
            };
            let submission_id = client
                .submit_input(
                    intent.into(),
                    mode.into(),
                    prompt_text,
                    parts,
                    response_schema,
                )
                .await?;

            if let Some(mut stream) = stream.take() {
                tokio::select! {
                    biased;
                    _ = &mut shutdown => return Ok(()),
                    res = wait_for_submit_events(shell, &target, &mut stream, &submission_id, json, out) => {
                        res?;
                    }
                }
            } else if json {
                let mut line = serde_json::to_string(&serde_json::json!({
                    "submission_id": submission_id,
                }))?;
                line.push('\n');
                out.write_all(line.as_bytes()).await?;
                out.flush().await?;
            } else {
                out.write_all(format!("{submission_id}\n").as_bytes())
                    .await?;
                out.flush().await?;
            }
            Ok(())
        }
        NsAction::Respond {
            target,
            request_id,
            response,
        } => {
            let target = validate_target_agent(&target)?;
            let request_id = request_id.trim();
            anyhow::ensure!(
                !request_id.is_empty() && !request_id.contains('/') && !request_id.contains(".."),
                "invalid request id `{request_id}`"
            );
            let payload = match response {
                Some(text) => text.into_bytes(),
                None => stdin_bytes.unwrap_or_default(),
            };
            let path = format!("{target}/requests/{request_id}/response");
            shell
                .write(&path, &payload)
                .await
                .map_err(|code| anyhow::anyhow!("respond `{path}` failed: {code:?}"))?;
            Ok(())
        }
        NsAction::Ctl {
            target,
            wait,
            json,
            command,
        } => {
            let target = validate_target_agent(&target)?;
            let raw_cmd = command.join(" ");
            anyhow::ensure!(
                !raw_cmd.trim().is_empty(),
                "`alan ns ctl` command must not be empty"
            );
            anyhow::ensure!(
                !raw_cmd.chars().any(|c| matches!(c, '\r' | '\n' | '\0')),
                "`alan ns ctl` command must not contain CR, LF, or NUL"
            );
            let client = RootAgentClient::new(shell.clone(), target);
            if !wait {
                return client.write_ctl(&raw_cmd).await;
            }
            let corr_id = uuid::Uuid::new_v4().to_string();
            let mut stream = client.event_stream().await?;
            client.write_ctl_correlated(&corr_id, &raw_cmd).await?;
            loop {
                let event = tokio::select! {
                    biased;
                    _ = &mut shutdown => return Ok(()),
                    ev = stream.next_event() => ev?,
                };
                if let EmbedEvent::ControlResult {
                    id,
                    command,
                    ok,
                    detail,
                } = &event
                    && id == &corr_id
                {
                    if json {
                        let mut line = serde_json::to_string(&embed_event_to_json(&event))?;
                        line.push('\n');
                        out.write_all(line.as_bytes()).await?;
                        out.flush().await?;
                    } else if let Some(detail) = detail {
                        out.write_all(format!("{command}: ok={ok} ({detail})\n").as_bytes())
                            .await?;
                        out.flush().await?;
                    } else {
                        out.write_all(format!("{command}: ok={ok}\n").as_bytes())
                            .await?;
                        out.flush().await?;
                    }
                    if !ok {
                        anyhow::bail!(
                            "ctl `{command}` failed: {}",
                            detail.as_deref().unwrap_or("rejected")
                        );
                    }
                    break;
                }
            }
            Ok(())
        }
        NsAction::Reify { .. } => {
            anyhow::bail!("`alan ns reify` must be invoked directly via `alan ns reify`")
        }
        NsAction::Metrics { workstream, follow } => {
            if follow {
                'reopen: loop {
                    let mut stream = shell
                        .tail_from("/mnt/metrics/events", 0)
                        .await
                        .context("open /mnt/metrics/events")?;
                    loop {
                        let read_result = tokio::select! {
                            biased;
                            _ = &mut shutdown => {
                                let _ = stream.close().await;
                                break 'reopen;
                            }
                            res = stream.read(65_536) => res,
                        };
                        match read_result {
                            Ok(bytes) if bytes.is_empty() => {
                                let _ = stream.close().await;
                                break 'reopen;
                            }
                            Ok(bytes) => {
                                out.write_all(&bytes).await?;
                                out.flush().await?;
                                if bytes.split(|b| *b == b'\n').any(|line| {
                                    serde_json::from_slice::<serde_json::Value>(line)
                                        .ok()
                                        .is_some_and(|v| v["reopen"].as_bool() == Some(true))
                                }) {
                                    let _ = stream.close().await;
                                    continue 'reopen;
                                }
                            }
                            Err(alan_ap::ErrorCode::NotFound) => {
                                let _ = stream.close().await;
                                continue 'reopen;
                            }
                            Err(err) => {
                                let _ = stream.close().await;
                                return Err(err.into());
                            }
                        }
                    }
                }
            } else {
                let path = match workstream {
                    Some(name) => {
                        anyhow::ensure!(
                            !name.is_empty()
                                && !name.contains(['/', '\\'])
                                && !matches!(name.as_str(), "." | ".."),
                            "invalid workstream name `{name}`"
                        );
                        format!("/mnt/metrics/workstreams/{name}.json")
                    }
                    None => "/mnt/metrics/summary.json".to_string(),
                };
                let bytes = shell
                    .cat(&path)
                    .await
                    .with_context(|| format!("read `{path}`"))?;
                out.write_all(&bytes).await?;
                if !bytes.ends_with(b"\n") {
                    out.write_all(b"\n").await?;
                }
                out.flush().await?;
            }
            Ok(())
        }
    }
}

fn slice_bytes(bytes: &[u8], offset: u64, max_bytes: Option<usize>) -> &[u8] {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let rest = &bytes[start..];
    match max_bytes {
        Some(limit) => &rest[..limit.min(rest.len())],
        None => rest,
    }
}

async fn is_request_pending(shell: &Shell, target: &str, request_id: &str) -> bool {
    let path = format!("{target}/requests/{request_id}/status");
    let Ok(bytes) = shell.cat(&path).await else {
        return false;
    };
    let Ok(status) = std::str::from_utf8(&bytes) else {
        return false;
    };
    status.trim() == "pending"
}

async fn wait_for_submit_events<W: AsyncWrite + Unpin>(
    shell: &Shell,
    target: &str,
    stream: &mut EmbedEventStream,
    submission_id: &str,
    json: bool,
    out: &mut W,
) -> Result<()> {
    let mut printed_text_needs_newline = false;
    let mut saw_our_submission = false;
    loop {
        let event = stream.next_event().await?;
        match &event {
            EmbedEvent::TextDelta {
                submission_id: Some(id),
                ..
            }
            | EmbedEvent::ThinkingDelta {
                submission_id: Some(id),
                ..
            }
            | EmbedEvent::Usage {
                submission_id: Some(id),
                ..
            } => {
                if id != submission_id {
                    continue;
                }
                saw_our_submission = true;
            }
            EmbedEvent::TurnFinished {
                submission_id: id, ..
            } => {
                if id != submission_id {
                    continue;
                }
                saw_our_submission = true;
            }
            EmbedEvent::PendingRequest { request_id, .. } => {
                if !is_request_pending(shell, target, request_id).await {
                    continue;
                }
            }
            EmbedEvent::AgentSettled { .. }
            | EmbedEvent::ToolStarted { .. }
            | EmbedEvent::ToolProgress { .. }
            | EmbedEvent::ToolFinished { .. }
            | EmbedEvent::YieldResolved { .. }
            | EmbedEvent::ControlResult { .. }
                if !saw_our_submission =>
            {
                continue;
            }
            _ => {}
        }

        if json {
            let mut line = serde_json::to_string(&embed_event_to_json(&event))?;
            line.push('\n');
            out.write_all(line.as_bytes()).await?;
            out.flush().await?;
        } else {
            match &event {
                EmbedEvent::TextDelta {
                    chunk, is_final, ..
                } => {
                    if !chunk.is_empty() {
                        out.write_all(chunk.as_bytes()).await?;
                        out.flush().await?;
                        printed_text_needs_newline = !chunk.ends_with('\n');
                    } else if *is_final && printed_text_needs_newline {
                        out.write_all(b"\n").await?;
                        out.flush().await?;
                        printed_text_needs_newline = false;
                    }
                }
                EmbedEvent::PendingRequest {
                    request_id,
                    kind,
                    prompt,
                    ..
                } => {
                    if printed_text_needs_newline {
                        out.write_all(b"\n").await?;
                        printed_text_needs_newline = false;
                    }
                    out.write_all(
                        format!("[yield request_id={request_id} kind={kind}] {prompt}\n")
                            .as_bytes(),
                    )
                    .await?;
                    out.flush().await?;
                }
                EmbedEvent::Error {
                    message,
                    recoverable,
                } => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[error recoverable={recoverable}] {message}"
                    );
                }
                EmbedEvent::TurnFinished {
                    submission_id: id,
                    status,
                    error,
                } if id == submission_id => {
                    if printed_text_needs_newline {
                        out.write_all(b"\n").await?;
                        printed_text_needs_newline = false;
                    }
                    if let Some(err) = error {
                        out.write_all(format!("[turn {id} {status:?}] {err}\n").as_bytes())
                            .await?;
                        out.flush().await?;
                    }
                }
                _ => {}
            }
        }

        match event {
            EmbedEvent::PendingRequest { .. } | EmbedEvent::AgentSettled { .. } => break,
            EmbedEvent::TurnFinished {
                submission_id: id,
                status,
                error,
            } if id == submission_id => {
                if !json && status == UiInputStatus::Failed {
                    anyhow::bail!(
                        "submission `{submission_id}` failed: {}",
                        error.unwrap_or_else(|| "unknown error".to_string())
                    );
                }
                break;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "ns_tests.rs"]
mod tests;
