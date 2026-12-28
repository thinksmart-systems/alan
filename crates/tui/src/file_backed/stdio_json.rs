use std::collections::HashMap;
use std::future::Future;

use alan_agent_protocol::{ContentPart, UiEvent, UiInputStatus, stream_schema};
use alan_ap::InProcessTransport;
use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::app::humanize_protocol_message;
use super::file_surface::{
    TapeRecordV1, action_ids_from_events, action_title, read_action_snapshot,
    read_latest_pending_request, write_machine_ctl,
};
use super::resume_picker::{HISTORY_CATALOG_PATH, RolloutHistoryCatalogView};
use super::stdio_completion;
use super::stdio_runner::{
    StdioTaskSnapshot, StdioTaskWaitContext, finish_stdio_task_if_ready,
    probe_root_agent_attachment, submit_stdio_task,
};
use super::tail::{
    StdioTailAttachment, close_stdio_tails, open_stdio_tail_attachment, tail_with_history,
};
use super::usage::read_usage;
use super::{drain_lines, run_stdio_task};

/// Exit code returned by one-shot `alan -p --json` when the agent pauses on a blocking yield.
pub const YIELD_EXIT_CODE: i32 = 42;

/// Maximum UTF-8 byte length of `ToolEnd.preview` in one-shot NDJSON output.
const TOOL_END_PREVIEW_MAX_BYTES: usize = 2048;

/// Options controlling one-shot CLI stdio task execution.
#[derive(Debug, Clone, Default)]
pub struct StdioTaskOptions {
    /// Additional content parts (such as image attachments) attached to the submission.
    pub parts: Vec<ContentPart>,
    /// Emit structured NDJSON events to stdout instead of buffered plain text.
    pub json: bool,
    /// Optional per-turn JSON Schema constraining the assistant output.
    pub response_schema: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum JsonStreamEvent {
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ToolStart {
        call_id: String,
        action_path: String,
        name: String,
        title: String,
    },
    ToolEnd {
        call_id: String,
        name: String,
        title: String,
        status: String,
        preview: String,
        preview_truncated: bool,
        action_path: String,
    },
    YieldRequested {
        request_id: String,
        kind: String,
        prompt: String,
        options: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rollout_id: Option<String>,
    },
    AgentSettled {
        quiesced: bool,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        cached_input_tokens: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u64>,
        context_window: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
    },
    TurnFinished {
        status: String,
        answer: String,
    },
    Error {
        error_code: &'static str,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        remediation: Option<&'static str>,
    },
}

/// Run one redirected or scripted task with optional attachments and NDJSON streaming.
pub async fn run_stdio_task_with_options(
    root_transport: InProcessTransport,
    agent_path: impl Into<String>,
    input: &str,
    options: StdioTaskOptions,
    interrupt: impl Future<Output = Result<()>>,
) -> Result<i32> {
    if !options.json && options.parts.is_empty() && options.response_schema.is_none() {
        return run_stdio_task(root_transport, agent_path, input, interrupt).await;
    }
    let task =
        StdioTaskWaitContext::new_with_options(input, options.parts, options.response_schema)?;
    let agent_path = agent_path.into();
    let shell = alan_shell::Shell::new(root_transport);
    let mut attachment = match open_stdio_tail_attachment(&shell, &agent_path).await {
        Ok(attachment) => attachment,
        Err(error) => {
            if options.json {
                let msg = humanize_protocol_message(&format!("{error:#}"));
                let _ = emit_json_event(&JsonStreamEvent::Error {
                    error_code: "ATTACHMENT_FAILED",
                    message: msg.clone(),
                    remediation: Some(
                        "Ensure the Alan instance is running and the selected Agent is reachable.",
                    ),
                })
                .await;
                let _ = emit_json_event(&JsonStreamEvent::TurnFinished {
                    status: "failed".to_string(),
                    answer: String::new(),
                })
                .await;
                bail!("{msg}");
            }
            return Err(super::stdio_runner::humanize_anyhow_error(error));
        }
    };
    if !options.json {
        return super::stdio_runner::run_opened_plain_stdio_task(
            &shell, task, attachment, interrupt,
        )
        .await;
    }

    let output_tail = tail_with_history(
        &shell,
        &format!("{}/io/output", attachment.agent_process_path),
    )
    .await
    .ok()
    .map(|(tail, _)| tail);
    let actions_tail = tail_with_history(
        &shell,
        &format!("{}/actions/events", attachment.agent_process_path),
    )
    .await
    .ok()
    .map(|(tail, _)| tail);

    let mut emitter = JsonEventEmitter::Stdout;
    let result = wait_for_stdio_json_answer_with_emitter(
        &shell,
        task,
        &mut attachment,
        output_tail,
        actions_tail,
        interrupt,
        &mut emitter,
    )
    .await;
    let close_result = close_stdio_tails(attachment.tape_tail, attachment.ui_tail).await;
    let exit_code = result?;
    close_result?;
    Ok(exit_code)
}

enum JsonEventEmitter<'a> {
    Stdout,
    #[cfg(test)]
    Buffer(&'a mut Vec<serde_json::Value>),
    #[cfg(not(test))]
    #[allow(
        dead_code,
        reason = "PhantomData keeps lifetime 'a used when test Buffer variant is compiled out"
    )]
    Phantom(std::marker::PhantomData<&'a ()>),
}

impl JsonEventEmitter<'_> {
    async fn emit(&mut self, event: &JsonStreamEvent) -> Result<()> {
        match self {
            Self::Stdout => emit_json_event(event).await,
            #[cfg(test)]
            Self::Buffer(events) => {
                events.push(serde_json::to_value(event)?);
                Ok(())
            }
            #[cfg(not(test))]
            Self::Phantom(_) => unreachable!(),
        }
    }
}

async fn emit_json_event(event: &JsonStreamEvent) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut line = serde_json::to_string(event)?;
    line.push('\n');
    let mut stdout = tokio::io::stdout();
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await?;
    Ok(())
}

enum JsonTurnOutcome {
    Completed {
        status: String,
        answer: String,
        code: i32,
    },
    Yielded {
        request_id: String,
        kind: String,
        prompt: String,
        options: Vec<String>,
        rollout_id: Option<String>,
    },
}

async fn wait_for_stdio_json_answer_with_emitter(
    shell: &alan_shell::Shell,
    task: StdioTaskWaitContext,
    attachment: &mut StdioTailAttachment,
    mut output_tail: Option<alan_shell::Tail>,
    mut actions_tail: Option<alan_shell::Tail>,
    interrupt: impl Future<Output = Result<()>>,
    emitter: &mut JsonEventEmitter<'_>,
) -> Result<i32> {
    submit_stdio_task(shell, &task, attachment).await?;

    tokio::pin!(interrupt);
    let mut tape_pending = Vec::new();
    let mut ui_pending = Vec::new();
    let mut output_pending = Vec::new();
    let mut actions_pending = Vec::new();
    let mut emitted_thinking = String::new();
    let mut action_states: HashMap<String, String> = HashMap::new();
    let mut interrupt_requested = false;
    let mut snapshot = StdioTaskSnapshot {
        task_started: false,
        waiting_for_response: false,
        assistant_answer: None,
        command_output: None,
        activity_state: None,
        task_error: None,
        completion: None,
    };
    let mut root_agent_pid_tick = tokio::time::interval(std::time::Duration::from_millis(250));
    root_agent_pid_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let outcome: Result<JsonTurnOutcome> = loop {
        tokio::select! {
            bytes = async {
                match output_tail.as_mut() {
                    Some(tail) => tail.read(4096).await,
                    None => std::future::pending().await,
                }
            } => {
                match bytes {
                    Ok(chunk) if !chunk.is_empty() => {
                        output_pending.extend_from_slice(&chunk);
                        emit_utf8_text_delta(&mut output_pending, emitter).await?;
                    }
                    _ => {
                        output_tail = None;
                    }
                }
            }
            bytes = async {
                match actions_tail.as_mut() {
                    Some(tail) => tail.read(4096).await,
                    None => std::future::pending().await,
                }
            } => {
                match bytes {
                    Ok(chunk) if !chunk.is_empty() => {
                        actions_pending.extend_from_slice(&chunk);
                        for id in action_ids_from_events(&mut actions_pending) {
                            process_json_action(shell, &attachment.agent_process_path, &id, &mut action_states, emitter).await?;
                        }
                    }
                    _ => {
                        actions_tail = None;
                    }
                }
            }
            bytes = attachment.tape_tail.read(4096) => {
                let bytes = match bytes {
                    Ok(bytes) if !bytes.is_empty() => bytes,
                    result => {
                        let error = match result {
                            Ok(_) => anyhow::anyhow!("Agent tape closed before the task completed"),
                            Err(err) => anyhow::anyhow!("read Agent tape failed: {err:?}"),
                        };
                        break Err(error.context("task outcome is unknown"));
                    }
                };
                tape_pending.extend_from_slice(&bytes);
                for line in drain_lines(&mut tape_pending) {
                    let Ok(record) = serde_json::from_slice::<TapeRecordV1>(&line) else {
                        continue;
                    };
                    if record.kind == "message" && record.belongs_to(&task.record.submission_id) {
                        snapshot.task_started = true;
                        if record.role == "assistant" {
                            snapshot.assistant_answer = Some(record.content);
                        }
                    }
                }
                match finish_stdio_task_if_ready(&mut snapshot) {
                    Ok(Some(answer)) => {
                        let (status, answer, code) = match answer {
                            super::stdio_runner::StdioTaskOutput::Agent(a) => {
                                ("completed".to_string(), a, 0)
                            }
                            super::stdio_runner::StdioTaskOutput::Command(c) => {
                                let status = if c.exit_code == 0 {
                                    "completed"
                                } else {
                                    "failed"
                                };
                                (status.to_string(), c.stdout, c.exit_code)
                            }
                        };
                        break Ok(JsonTurnOutcome::Completed { status, answer, code });
                    }
                    Ok(None) => {}
                    Err(error) => break Err(error),
                }
            }
            bytes = attachment.ui_tail.read(4096) => {
                let bytes = match bytes {
                    Ok(bytes) if !bytes.is_empty() => bytes,
                    result => {
                        let error = match result {
                            Ok(_) => anyhow::anyhow!("Agent UI event stream closed before the task completed"),
                            Err(err) => anyhow::anyhow!("read Agent UI events failed: {err:?}"),
                        };
                        break Err(error.context("task outcome is unknown"));
                    }
                };
                ui_pending.extend_from_slice(&bytes);
                for line in drain_lines(&mut ui_pending) {
                    let event = serde_json::from_slice::<UiEvent>(&line)
                        .map_err(|err| anyhow::anyhow!("parse Agent UI event failed: {err}"))?;
                    match event {
                        UiEvent::Thinking { snapshot: ref thinking } => {
                            if let Some(delta) = thinking_delta(&mut emitted_thinking, &thinking.text) {
                                emitter.emit(&JsonStreamEvent::ThinkingDelta { text: delta }).await?;
                            }
                        }
                        UiEvent::Error { ref message, .. } => {
                            emitter.emit(&JsonStreamEvent::Error {
                                error_code: stream_schema::runtime_error_code(false),
                                message: humanize_protocol_message(message),
                                remediation: None,
                            })
                            .await?;
                        }
                        UiEvent::AgentSettled { quiesced, .. } => {
                            emitter.emit(&JsonStreamEvent::AgentSettled { quiesced }).await?;
                        }
                        event @ (UiEvent::Activity { .. } | UiEvent::InputCompleted { .. }) => {
                            stdio_completion::observe_event(&task.record.submission_id, &mut snapshot, event);
                        }
                        UiEvent::Plan { .. } | UiEvent::Notice { .. } | UiEvent::ControlResult { .. } => {}
                    }
                }
                if interrupt_requested && snapshot.completion.is_none() {
                    let _ = write_machine_ctl(
                        shell,
                        &attachment.agent_process_path,
                        &format!("queue-v1 interrupt {}", task.record.submission_id),
                    )
                    .await;
                    break Err(anyhow::anyhow!("Agent input cancellation requested"));
                }
                if snapshot.completion.is_none() && snapshot.waiting_for_response {
                    let yield_event = inspect_pending_yield_request(shell, attachment).await;
                    break Ok(yield_event);
                }
                stdio_completion::refresh_answer_after_completion(
                    shell,
                    &attachment.agent_process_path,
                    &task,
                    &mut snapshot,
                )
                .await
                .context("final task outcome is unknown")?;
                if snapshot.completion.is_some()
                    && let Some(err) = snapshot.task_error.take()
                {
                    let (status, error_code) =
                        if snapshot.completion == Some(UiInputStatus::Cancelled) {
                            ("cancelled", "TASK_CANCELLED")
                        } else {
                            ("failed", "TASK_FAILED")
                        };
                    let msg = humanize_protocol_message(&err);
                    emitter
                        .emit(&JsonStreamEvent::Error {
                            error_code,
                            message: msg.clone(),
                            remediation: None,
                        })
                        .await?;
                    break Ok(JsonTurnOutcome::Completed {
                        status: status.to_string(),
                        answer: msg,
                        code: 1,
                    });
                }
                match finish_stdio_task_if_ready(&mut snapshot) {
                    Ok(Some(answer)) => {
                        let (status, answer, code) = match answer {
                            super::stdio_runner::StdioTaskOutput::Agent(a) => {
                                ("completed".to_string(), a, 0)
                            }
                            super::stdio_runner::StdioTaskOutput::Command(c) => {
                                let status = if c.exit_code == 0 {
                                    "completed"
                                } else {
                                    "failed"
                                };
                                (status.to_string(), c.stdout, c.exit_code)
                            }
                        };
                        break Ok(JsonTurnOutcome::Completed { status, answer, code });
                    }
                    Ok(None) => {}
                    Err(error) => break Err(error),
                }
            }
            _ = root_agent_pid_tick.tick() => {
                probe_root_agent_attachment(shell, attachment).await?;
            }
            signal = &mut interrupt, if !interrupt_requested => {
                signal?;
                interrupt_requested = true;
                if snapshot.completion.is_none() {
                    let _ = write_machine_ctl(
                        shell,
                        &attachment.agent_process_path,
                        &format!("queue-v1 interrupt {}", task.record.submission_id),
                    )
                    .await;
                    break Err(anyhow::anyhow!("Agent input cancellation requested"));
                }
            }
        }
    };

    // Close helper tails cleanly before final usage/turn_finished emission.
    if let Some(tail) = output_tail {
        let _ = tail.close().await;
    }
    if let Some(tail) = actions_tail {
        let _ = tail.close().await;
    }
    if !output_pending.is_empty() {
        let text = String::from_utf8_lossy(&output_pending).into_owned();
        if !text.is_empty() {
            emitter.emit(&JsonStreamEvent::TextDelta { text }).await?;
        }
    }

    match outcome {
        Ok(JsonTurnOutcome::Completed {
            status,
            answer,
            code,
        }) => {
            if let Some(u) = read_usage(shell, &attachment.agent_process_path).await {
                emitter
                    .emit(&JsonStreamEvent::Usage {
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cached_input_tokens: u.cached_input_tokens,
                        reasoning_tokens: u.reasoning_tokens,
                        context_window: u.context_window,
                        cost_usd: u.session_cost_usd.or(u.cost_usd),
                    })
                    .await?;
            }
            emitter
                .emit(&JsonStreamEvent::TurnFinished { status, answer })
                .await?;
            Ok(code)
        }
        Ok(JsonTurnOutcome::Yielded {
            request_id,
            kind,
            prompt,
            options,
            rollout_id,
        }) => {
            emitter
                .emit(&JsonStreamEvent::YieldRequested {
                    request_id,
                    kind,
                    prompt,
                    options,
                    rollout_id,
                })
                .await?;
            emitter
                .emit(&JsonStreamEvent::TurnFinished {
                    status: "yielded".to_string(),
                    answer: String::new(),
                })
                .await?;
            Ok(YIELD_EXIT_CODE)
        }
        Err(error) => {
            let msg = humanize_protocol_message(&format!("{error:#}"));
            let error_code = classify_ndjson_error(&msg);
            emitter
                .emit(&JsonStreamEvent::Error {
                    error_code,
                    message: msg.clone(),
                    remediation: None,
                })
                .await?;
            emitter
                .emit(&JsonStreamEvent::TurnFinished {
                    status: "failed".to_string(),
                    answer: String::new(),
                })
                .await?;
            bail!("{msg}")
        }
    }
}

async fn inspect_pending_yield_request(
    shell: &alan_shell::Shell,
    attachment: &StdioTailAttachment,
) -> JsonTurnOutcome {
    let agent_path = &attachment.agent_process_path;
    let rollout_id = read_current_rollout_id(shell, attachment).await;
    if let Ok(Some(req)) = read_latest_pending_request(shell, agent_path).await {
        let parsed = serde_json::from_str::<serde_json::Value>(&req.options).ok();
        let options = parsed
            .as_ref()
            .and_then(|v| v.get("options"))
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        return JsonTurnOutcome::Yielded {
            request_id: req.id,
            kind: req.kind.trim().to_string(),
            prompt: req.prompt,
            options,
            rollout_id,
        };
    }
    JsonTurnOutcome::Yielded {
        request_id: String::new(),
        kind: "unknown".to_string(),
        prompt: String::new(),
        options: Vec::new(),
        rollout_id,
    }
}

async fn read_current_rollout_id(
    shell: &alan_shell::Shell,
    target: &StdioTailAttachment,
) -> Option<String> {
    let id = if target.root_agent_pid.is_some() {
        let bytes = shell.cat(HISTORY_CATALOG_PATH).await.ok()?;
        let catalog: RolloutHistoryCatalogView = serde_json::from_slice(&bytes).ok()?;
        catalog.current_rollout_id?
    } else {
        // A one-shot Process may have a recording without a mounted project history.
        let path = format!("{}/machine/ui/continuity", target.agent_process_path);
        let bytes = shell.cat(&path).await.ok()?;
        let view: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        view["runtime"]["recording"].as_str()?.to_owned()
    };
    (!id.trim().is_empty()).then_some(id)
}

async fn emit_utf8_text_delta(
    pending: &mut Vec<u8>,
    emitter: &mut JsonEventEmitter<'_>,
) -> Result<()> {
    let valid_up_to = match std::str::from_utf8(pending) {
        Ok(_) => pending.len(),
        Err(err) => err.valid_up_to(),
    };
    if valid_up_to == 0 {
        return Ok(());
    }
    let valid_bytes: Vec<u8> = pending.drain(..valid_up_to).collect();
    if let Ok(text) = String::from_utf8(valid_bytes)
        && !text.is_empty()
    {
        emitter.emit(&JsonStreamEvent::TextDelta { text }).await?;
    }
    Ok(())
}

async fn process_json_action(
    shell: &alan_shell::Shell,
    agent_path: &str,
    action_id: &str,
    states: &mut HashMap<String, String>,
    emitter: &mut JsonEventEmitter<'_>,
) -> Result<()> {
    let Ok(snapshot) = read_action_snapshot(shell, agent_path, action_id).await else {
        return Ok(());
    };
    let status = snapshot.status.trim().to_string();
    if states.get(action_id) == Some(&status) {
        return Ok(());
    }
    let title = action_title(&snapshot);
    let was_started = states.contains_key(action_id);
    let action_path = format!("{agent_path}/actions/{action_id}");
    if matches!(status.as_str(), "running" | "pending") && !was_started {
        states.insert(action_id.to_string(), status);
        emitter
            .emit(&JsonStreamEvent::ToolStart {
                call_id: action_id.to_string(),
                action_path,
                name: snapshot.name,
                title,
            })
            .await?;
    } else if matches!(
        status.as_str(),
        "completed" | "failed" | "rejected" | "cancelled"
    ) {
        if !was_started {
            emitter
                .emit(&JsonStreamEvent::ToolStart {
                    call_id: action_id.to_string(),
                    action_path: action_path.clone(),
                    name: snapshot.name.clone(),
                    title: title.clone(),
                })
                .await?;
        }
        states.insert(action_id.to_string(), status.clone());
        let (preview, preview_truncated) = extract_bounded_tool_preview(
            &snapshot.output,
            &snapshot.result,
            TOOL_END_PREVIEW_MAX_BYTES,
        );
        emitter
            .emit(&JsonStreamEvent::ToolEnd {
                call_id: action_id.to_string(),
                name: snapshot.name,
                title,
                status,
                preview,
                preview_truncated,
                action_path,
            })
            .await?;
    }
    Ok(())
}

fn bound_utf8_preview(raw: &str, max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (raw.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    (raw[..end].to_string(), true)
}

fn extract_bounded_tool_preview(output: &str, result: &str, max_bytes: usize) -> (String, bool) {
    if !output.trim().is_empty() {
        return bound_utf8_preview(output, max_bytes);
    }
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(result)
        && let Some(result_preview) = parsed
            .get("result_preview")
            .and_then(serde_json::Value::as_str)
    {
        let (preview, local_truncated) = bound_utf8_preview(result_preview, max_bytes);
        let upstream_truncated = parsed
            .get("preview_truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        return (preview, local_truncated || upstream_truncated);
    }
    bound_utf8_preview(result, max_bytes)
}

fn classify_ndjson_error(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("cancellation") || lower.contains("cancelled") {
        "TASK_CANCELLED"
    } else if lower.contains("closed before") {
        "STREAM_CLOSED"
    } else {
        "RUNTIME_ERROR"
    }
}

fn thinking_delta(emitted: &mut String, current: &str) -> Option<String> {
    if current.is_empty() || current == emitted {
        return None;
    }
    let delta = if let Some(rest) = current.strip_prefix(emitted.as_str()) {
        rest.to_string()
    } else {
        current.to_string()
    };
    *emitted = current.to_string();
    (!delta.is_empty()).then_some(delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_all_required_ndjson_event_variants() {
        let events = [
            JsonStreamEvent::TextDelta { text: "hi".into() },
            JsonStreamEvent::ThinkingDelta {
                text: "plan".into(),
            },
            JsonStreamEvent::ToolStart {
                call_id: "1".into(),
                action_path: "/agent/1/actions/1".into(),
                name: "bash".into(),
                title: "Run tests".into(),
            },
            JsonStreamEvent::ToolEnd {
                call_id: "1".into(),
                name: "bash".into(),
                title: "Run tests".into(),
                status: "completed".into(),
                preview: "ok".into(),
                preview_truncated: false,
                action_path: "/agent/1/actions/1".into(),
            },
            JsonStreamEvent::YieldRequested {
                request_id: "r0".into(),
                kind: "confirmation".into(),
                prompt: "Approve?".into(),
                options: vec!["approve".into(), "deny".into()],
                rollout_id: Some("rollout-1".into()),
            },
            JsonStreamEvent::AgentSettled { quiesced: true },
            JsonStreamEvent::Usage {
                input_tokens: 100,
                output_tokens: 25,
                cached_input_tokens: None,
                reasoning_tokens: None,
                context_window: 128_000,
                cost_usd: Some(0.001),
            },
            JsonStreamEvent::TurnFinished {
                status: "completed".into(),
                answer: "done".into(),
            },
            JsonStreamEvent::Error {
                error_code: "RUNTIME_ERROR",
                message: "boom".into(),
                remediation: None,
            },
        ];
        let types: Vec<String> = events
            .iter()
            .map(|e| {
                let v: serde_json::Value = serde_json::to_value(e).unwrap();
                v["type"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            types,
            [
                "text_delta",
                "thinking_delta",
                "tool_start",
                "tool_end",
                "yield_requested",
                "agent_settled",
                "usage",
                "turn_finished",
                "error",
            ]
        );
    }

    #[test]
    fn stdio_task_options_wires_response_schema_into_user_input_record() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "ok": { "type": "boolean" } },
            "required": ["ok"]
        });
        let options = StdioTaskOptions {
            parts: Vec::new(),
            json: true,
            response_schema: Some(schema.clone()),
        };
        let task = StdioTaskWaitContext::new_with_options(
            "return ok",
            options.parts,
            options.response_schema,
        )
        .unwrap();
        assert_eq!(task.record.response_schema, Some(schema));
    }

    #[tokio::test]
    async fn json_mode_yield_emits_yield_requested_and_returns_exit_code_42() {
        check_json_yield(false).await;
        check_json_yield(true).await;
    }

    async fn check_json_yield(independent: bool) {
        use super::super::stdio_tests;
        use alan_agent_protocol::UiActivitySnapshot;
        use alan_ap::FileServer;

        assert_eq!(YIELD_EXIT_CODE, 42);
        let (shell, agent_root, _, root_pid) = stdio_tests::live_root_agent().await;
        let pid = if independent {
            stdio_tests::bind_independent_session(&shell, &agent_root).await
        } else {
            root_pid
        };
        let path = format!("/agent/{pid}");
        let target = if independent { &path } else { "/agent/root" };
        let mut attachment = open_stdio_tail_attachment(&shell, target).await.unwrap();

        let fid = alan_ap::Fid::new(910_001);
        agent_root
            .walk(
                alan_ap::Fid::new(0),
                fid,
                &[pid.clone(), "requests".into(), "clone".into()],
            )
            .await
            .unwrap();
        agent_root
            .open(fid, alan_ap::OpenMode::ReadWrite)
            .await
            .unwrap();
        let req_id = String::from_utf8(agent_root.read(fid, 0, 4096).await.unwrap()).unwrap();
        agent_root.clunk(fid).await.unwrap();
        let req_path = format!("{path}/requests/{}", req_id.trim());
        for (field, value) in [
            ("kind", "confirmation"),
            ("prompt", "Approve deployment?"),
            ("options", r#"{"options":["approve","deny"]}"#),
        ] {
            shell
                .write(&format!("{req_path}/{field}"), value.as_bytes())
                .await
                .unwrap();
        }

        let task = StdioTaskWaitContext::new("deploy").unwrap();
        let mut activity = UiActivitySnapshot::paused(None);
        activity.waiting_submission_ids = vec![task.record.submission_id.clone()];
        shell
            .write_exclusive(
                &format!("{path}/machine/ui/events"),
                format!(
                    "{}\n",
                    serde_json::to_string(&UiEvent::Activity { snapshot: activity }).unwrap()
                )
                .as_bytes(),
            )
            .await
            .unwrap();

        let mut recorded_events = Vec::new();
        let mut emitter = JsonEventEmitter::Buffer(&mut recorded_events);
        let code = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wait_for_stdio_json_answer_with_emitter(
                &shell,
                task,
                &mut attachment,
                None,
                None,
                std::future::pending(),
                &mut emitter,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(code, YIELD_EXIT_CODE);
        assert_eq!(recorded_events.len(), 2, "{:?}", recorded_events);
        assert_eq!(recorded_events[0]["type"], "yield_requested");
        if independent {
            assert_eq!(recorded_events[0]["rollout_id"], "session-rollout");
            assert!(shell.cat("/agent/root/io/input").await.unwrap().is_empty());
        }
        assert_eq!(recorded_events[0]["request_id"], req_id.trim());
        assert_eq!(recorded_events[0]["kind"], "confirmation");
        assert_eq!(recorded_events[0]["prompt"], "Approve deployment?");
        assert_eq!(
            recorded_events[0]["options"],
            serde_json::json!(["approve", "deny"])
        );
        assert_eq!(recorded_events[1]["type"], "turn_finished");
        assert_eq!(recorded_events[1]["status"], "yielded");
        assert_eq!(recorded_events[1]["answer"], "");

        super::super::tail::close_stdio_tails(attachment.tape_tail, attachment.ui_tail)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn tool_end_bounds_large_output_with_preview_truncated_and_action_path() {
        use super::super::stdio_tests;
        use alan_ap::FileServer;

        let (shell, agent_root, _, pid) = stdio_tests::live_root_agent().await;
        let path = format!("/agent/{pid}");
        let fid = alan_ap::Fid::new(910_002);
        agent_root
            .walk(
                alan_ap::Fid::new(0),
                fid,
                &[pid.clone(), "actions".into(), "clone".into()],
            )
            .await
            .unwrap();
        agent_root
            .open(fid, alan_ap::OpenMode::ReadWrite)
            .await
            .unwrap();
        let action_id = String::from_utf8(agent_root.read(fid, 0, 4096).await.unwrap())
            .unwrap()
            .trim()
            .to_string();
        agent_root.clunk(fid).await.unwrap();

        let action_path = format!("{path}/actions/{action_id}");
        let big_output = format!(
            "{}😀{}",
            "a".repeat(TOOL_END_PREVIEW_MAX_BYTES - 1),
            "z".repeat(128)
        );
        shell
            .write(&format!("{action_path}/name"), b"bash")
            .await
            .unwrap();
        shell
            .write(&format!("{action_path}/output"), big_output.as_bytes())
            .await
            .unwrap();
        shell
            .write(&format!("{action_path}/status"), b"completed")
            .await
            .unwrap();

        let mut states = HashMap::new();
        let mut events = Vec::new();
        let mut emitter = JsonEventEmitter::Buffer(&mut events);
        process_json_action(&shell, &path, &action_id, &mut states, &mut emitter)
            .await
            .unwrap();

        let end = events
            .iter()
            .find(|e| e["type"] == "tool_end")
            .expect("tool_end event");
        let preview = end["preview"].as_str().unwrap();
        assert_eq!(end["call_id"], action_id);
        assert!(preview.len() <= TOOL_END_PREVIEW_MAX_BYTES);
        assert_eq!(end["preview_truncated"], true);
        assert_eq!(end["action_path"], action_path);
        assert!(end.get("output").is_none());
    }
}
