//! Host-side async `aP` broker driving the confined `codemode` worker subprocess.
//!
//! Coordinates worker lifecycle, bounded concurrency, per-script call caps,
//! wall-clock timeout, cancellation, and unforgeable projected/redacted envelopes.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use alan_agent_engine::redact_secret_tokens;
use alan_agent_engine::tools::ToolContext;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::namespace_fs::{NamespaceFs, NamespaceReadBudget};

use super::CodemodeScript;
use super::command;
use super::intelligence::{handle_llm_decide, handle_mcp_read_only};
use super::limits::{CodemodeErrorCode, CodemodeLimits};
use super::manifest::{
    CodemodeExecutionMode, ObservedInputLedger, build_evaluation_manifest, sha256_hex,
};
use super::ops::execute_ns_op;
use super::propose::ProposalLedger;
use super::protocol::{
    FrameReadError, FrameWriteError, HostToWorker, NsOp, NsResponsePayload, ProtocolError,
    WorkerToHost, bound_error_message, bound_logs, bound_value_for_output, read_bounded_line,
    write_frame,
};
use super::sandbox::{SpawnError, WorkerLaunch, spawn_confined_worker};

const MAX_STDERR_CAPTURE_BYTES: usize = 4 * 1024;
const MAX_REJECTED_LIMIT_SPAM: usize = 16;

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct BrokerStats {
    pub(super) ap_calls: usize,
    pub(super) bytes_read: usize,
    pub(super) decisions_used: usize,
}

#[derive(Clone)]
pub(super) struct BrokerShared {
    pub(super) ns: NamespaceFs,
    pub(super) ctx: ToolContext,
    pub(super) initial_cwd: String,
    pub(super) limits: CodemodeLimits,
    pure: bool,
    semaphore: Arc<Semaphore>,
    ap_calls: Arc<AtomicUsize>,
    pub(super) decisions_reserved: Arc<AtomicUsize>,
    pub(super) decisions_used: Arc<AtomicUsize>,
    pub(super) read_budget: NamespaceReadBudget,
    pub(super) deadline: tokio::time::Instant,
    rejected_limit_calls: Arc<AtomicUsize>,
    pub(super) observed_inputs: Arc<ObservedInputLedger>,
    pub(super) cancel: CancellationToken,
}

enum BrokerOutcome {
    Finished {
        ok: bool,
        value: Value,
        error_code: Option<CodemodeErrorCode>,
        message: Option<String>,
        logs: Vec<String>,
        truncated: bool,
    },
    Failed {
        error_code: CodemodeErrorCode,
        message: String,
    },
}

/// Execute a validated `codemode` script via an ephemeral confined worker subprocess.
pub(super) async fn run_codemode(
    script: CodemodeScript,
    initial_cwd: String,
    limits: CodemodeLimits,
    ctx: &ToolContext,
    launch: &WorkerLaunch,
    cancel: CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<Value> {
    let start = Instant::now();
    let Some(transport) = ctx.namespace().cloned() else {
        return Err(anyhow!("codemode requires an attached process namespace"));
    };

    let mode = if script.pure {
        CodemodeExecutionMode::PureFile
    } else {
        CodemodeExecutionMode::AsyncAp
    };
    let script_sha256 = sha256_hex(script.code.as_bytes());
    let source_ref = script.source_ref.clone();
    let manifest_cwd = initial_cwd.clone();
    let observed_inputs = Arc::new(ObservedInputLedger::new());
    if script.pure
        && let Some(ref src_path) = source_ref
    {
        observed_inputs.record(
            src_path.clone(),
            "file",
            Some(script.code.len() as u64),
            Some(format!("sha256:{script_sha256}")),
        );
    }

    let record_manifest = |success: bool,
                           error_code: Option<CodemodeErrorCode>,
                           proposals: &[Value],
                           stats: BrokerStats| {
        let manifest = build_evaluation_manifest(
            ctx,
            mode,
            script_sha256.clone(),
            source_ref.clone(),
            manifest_cwd.clone(),
            success,
            error_code,
            &observed_inputs,
            proposals,
            start.elapsed().as_millis() as u64,
            stats,
        );
        if let Ok(mut value) = serde_json::to_value(manifest) {
            ctx.project_value(&mut value);
            redact_json_secrets_nested(&mut value, false);
            ctx.record_codemode_evaluation_manifest(value);
        }
    };

    if cancel.is_cancelled() {
        record_manifest(
            false,
            Some(CodemodeErrorCode::Cancelled),
            &[],
            BrokerStats::default(),
        );
        return Ok(finalize_error_envelope(
            ctx,
            CodemodeErrorCode::Cancelled,
            "codemode execution cancelled before launch".to_string(),
            Vec::new(),
            start,
            BrokerStats::default(),
        ));
    }

    let mut child = match spawn_confined_worker(launch, ctx.trust_posture()) {
        Ok(child) => child,
        Err(SpawnError::SandboxUnavailable(message)) => {
            record_manifest(
                false,
                Some(CodemodeErrorCode::SandboxUnavailable),
                &[],
                BrokerStats::default(),
            );
            return Ok(finalize_error_envelope(
                ctx,
                CodemodeErrorCode::SandboxUnavailable,
                message,
                Vec::new(),
                start,
                BrokerStats::default(),
            ));
        }
        Err(SpawnError::LaunchFailed(message)) => {
            record_manifest(
                false,
                Some(CodemodeErrorCode::WorkerCrashed),
                &[],
                BrokerStats::default(),
            );
            return Ok(finalize_error_envelope(
                ctx,
                CodemodeErrorCode::WorkerCrashed,
                message,
                Vec::new(),
                start,
                BrokerStats::default(),
            ));
        }
    };

    let Some(mut child_stdin) = child.stdin.take() else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        record_manifest(
            false,
            Some(CodemodeErrorCode::WorkerCrashed),
            &[],
            BrokerStats::default(),
        );
        return Ok(finalize_error_envelope(
            ctx,
            CodemodeErrorCode::WorkerCrashed,
            "worker subprocess stdin pipe missing".to_string(),
            Vec::new(),
            start,
            BrokerStats::default(),
        ));
    };
    let Some(child_stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        record_manifest(
            false,
            Some(CodemodeErrorCode::WorkerCrashed),
            &[],
            BrokerStats::default(),
        );
        return Ok(finalize_error_envelope(
            ctx,
            CodemodeErrorCode::WorkerCrashed,
            "worker subprocess stdout pipe missing".to_string(),
            Vec::new(),
            start,
            BrokerStats::default(),
        ));
    };
    let child_stderr = child.stderr.take();

    let stderr_handle = tokio::spawn(async move {
        let mut collected = Vec::new();
        if let Some(stderr) = child_stderr {
            let mut limited = stderr.take(MAX_STDERR_CAPTURE_BYTES as u64);
            let _ = limited.read_to_end(&mut collected).await;
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut limited.into_inner(), &mut sink).await;
        }
        String::from_utf8_lossy(&collected).trim().to_string()
    });

    let max_frame_bytes = limits.max_frame_bytes;
    let (tx_worker, mut rx_worker) = mpsc::channel::<HostToWorker>(64);
    let writer_handle = tokio::spawn(async move {
        while let Some(frame) = rx_worker.recv().await {
            match write_frame(&mut child_stdin, &frame, max_frame_bytes).await {
                Ok(()) => {}
                Err(FrameWriteError::TooLarge { actual, limit }) => {
                    if let HostToWorker::NsResponse { id, .. } = frame {
                        let fallback = HostToWorker::NsResponse {
                            id,
                            result: NsResponsePayload::Error(ProtocolError {
                                error_code: CodemodeErrorCode::ReadLimit,
                                message: format!(
                                    "namespace response ({actual} bytes serialized) exceeded {limit} byte frame limit"
                                ),
                            }),
                        };
                        if write_frame(&mut child_stdin, &fallback, max_frame_bytes)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                Err(FrameWriteError::Serialize(_) | FrameWriteError::Io(_)) => break,
            }
        }
    });

    let broker_cancel = cancel.child_token();

    let read_budget = NamespaceReadBudget::new(limits.max_total_read_bytes);
    let shared = BrokerShared {
        ns: NamespaceFs::with_observer(transport, ctx.clone())
            .with_read_budget(read_budget.clone()),
        ctx: ctx.clone(),
        initial_cwd: initial_cwd.clone(),
        limits,
        pure: script.pure,
        semaphore: Arc::new(Semaphore::new(limits.max_concurrent_calls)),
        ap_calls: Arc::new(AtomicUsize::new(0)),
        decisions_reserved: Arc::new(AtomicUsize::new(0)),
        decisions_used: Arc::new(AtomicUsize::new(0)),
        read_budget,
        deadline,
        rejected_limit_calls: Arc::new(AtomicUsize::new(0)),
        observed_inputs: Arc::clone(&observed_inputs),
        cancel: broker_cancel.clone(),
    };

    // `keep_command` reuses this invocation's exact source bytes and input; no
    // second path lookup or file load happens after the run.
    let retained = script
        .keep_command
        .then(|| (script.code.clone(), script.input.clone()));
    let init_frame = HostToWorker::Init {
        code: script.code,
        cwd: initial_cwd.clone(),
        limits: limits.to_worker_limits(),
        pure: script.pure,
        input: script.input,
    };
    let init_sent = tx_worker.send(init_frame).await.is_ok();

    let mut proposals = ProposalLedger::new(initial_cwd, limits.max_proposals);
    let mut rejected_proposal_calls = 0usize;
    let mut stdout_reader = BufReader::new(child_stdout);
    let mut join_set = JoinSet::new();
    // Declare `_cancel_guard` AFTER `join_set` so dropping `run_codemode` cancels
    // `broker_cancel` BEFORE `join_set` aborts in-flight tasks.
    let _cancel_guard = CancelOnDrop(broker_cancel.clone());
    let timeout_sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(timeout_sleep);

    let mut outcome = if !init_sent {
        BrokerOutcome::Failed {
            error_code: CodemodeErrorCode::WorkerCrashed,
            message: "failed to deliver Init frame to codemode worker".to_string(),
        }
    } else {
        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    break BrokerOutcome::Failed {
                        error_code: CodemodeErrorCode::Cancelled,
                        message: "codemode execution cancelled".to_string(),
                    };
                }
                () = &mut timeout_sleep => {
                    break BrokerOutcome::Failed {
                        error_code: CodemodeErrorCode::Timeout,
                        message: format!("codemode script exceeded {}ms timeout", limits.timeout_ms),
                    };
                }
                line_res = read_bounded_line(&mut stdout_reader, max_frame_bytes) => {
                    match line_res {
                        Ok(Some(line)) => {
                            match serde_json::from_slice::<WorkerToHost>(&line) {
                                Ok(WorkerToHost::NsRequest {
                                    id,
                                    op: NsOp::Propose,
                                    args,
                                }) => {
                                    if shared.pure {
                                        break BrokerOutcome::Failed {
                                            error_code: CodemodeErrorCode::PathDenied,
                                            message: "pure codemode worker cannot emit proposals"
                                                .to_string(),
                                        };
                                    }
                                    let response = match proposals.record(&args) {
                                        Ok(ack) => HostToWorker::NsResponse {
                                            id,
                                            result: NsResponsePayload::Ok(ack),
                                        },
                                        Err(err) => {
                                            rejected_proposal_calls += 1;
                                            if rejected_proposal_calls >= MAX_REJECTED_LIMIT_SPAM {
                                                break BrokerOutcome::Failed {
                                                    error_code: err.error_code,
                                                    message: "worker repeatedly emitted rejected proposals"
                                                        .to_string(),
                                                };
                                            }
                                            HostToWorker::NsResponse {
                                                id,
                                                result: NsResponsePayload::Error(err),
                                            }
                                        }
                                    };
                                    let task_tx = tx_worker.clone();
                                    join_set.spawn(async move {
                                        let _ = task_tx.send(response).await;
                                    });
                                }
                                Ok(WorkerToHost::NsRequest { id, op, args }) => {
                                    if shared.pure {
                                        break BrokerOutcome::Failed {
                                            error_code: CodemodeErrorCode::PathDenied,
                                            message: "pure codemode worker cannot access the namespace"
                                                .to_string(),
                                        };
                                    }
                                    if shared.rejected_limit_calls.load(Ordering::Relaxed)
                                        >= MAX_REJECTED_LIMIT_SPAM
                                    {
                                        let code = if op == NsOp::LlmDecide {
                                            CodemodeErrorCode::DecisionLimit
                                        } else if shared.ap_calls.load(Ordering::Relaxed)
                                            >= limits.max_calls
                                        {
                                            CodemodeErrorCode::CallLimit
                                        } else {
                                            CodemodeErrorCode::ReadLimit
                                        };
                                        break BrokerOutcome::Failed {
                                            error_code: code,
                                            message: "worker repeatedly exceeded resource budget"
                                                .to_string(),
                                        };
                                    }
                                    let task_shared = shared.clone();
                                    let task_tx = tx_worker.clone();
                                    join_set.spawn(async move {
                                        let response =
                                            dispatch_ns_request(&task_shared, id, op, args).await;
                                        let _ = task_tx.send(response).await;
                                    });
                                }
                                Ok(WorkerToHost::Finished {
                                    ok,
                                    value,
                                    error_code,
                                    message,
                                    logs,
                                    truncated,
                                }) => {
                                    break BrokerOutcome::Finished {
                                        ok,
                                        value,
                                        error_code,
                                        message,
                                        logs,
                                        truncated,
                                    };
                                }
                                Err(err) => {
                                    break BrokerOutcome::Failed {
                                        error_code: CodemodeErrorCode::WorkerCrashed,
                                        message: format!("malformed worker protocol frame: {err}"),
                                    };
                                }
                            }
                        }
                        Ok(None) => {
                            break BrokerOutcome::Failed {
                                error_code: CodemodeErrorCode::WorkerCrashed,
                                message: "codemode worker exited before sending Finished frame"
                                    .to_string(),
                            };
                        }
                        Err(FrameReadError::TooLarge { limit }) => {
                            break BrokerOutcome::Failed {
                                error_code: CodemodeErrorCode::WorkerCrashed,
                                message: format!("codemode worker frame exceeded {limit} bytes"),
                            };
                        }
                        Err(FrameReadError::Io(err)) => {
                            break BrokerOutcome::Failed {
                                error_code: CodemodeErrorCode::WorkerCrashed,
                                message: format!("failed reading codemode worker stdout: {err}"),
                            };
                        }
                    }
                }
            }
        }
    };

    broker_cancel.cancel();
    join_set.abort_all();
    while join_set.join_next().await.is_some() {}
    drop(tx_worker);
    // Abort the pipe writer before child teardown so a blocked `write_all` on a full
    // stdin pipe buffer drops `child_stdin` immediately instead of stalling worker kill/reap.
    writer_handle.abort();

    let clean_finish = matches!(outcome, BrokerOutcome::Finished { .. });
    if clean_finish {
        if tokio::time::timeout(Duration::from_millis(200), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
        }
    } else {
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    }
    let _ = tokio::time::timeout(Duration::from_millis(200), writer_handle).await;

    let mut stderr_handle = stderr_handle;
    let stderr_tail =
        match tokio::time::timeout(Duration::from_millis(200), &mut stderr_handle).await {
            Ok(Ok(tail)) => tail,
            Ok(Err(_)) => String::new(),
            Err(_) => {
                stderr_handle.abort();
                String::new()
            }
        };

    if let BrokerOutcome::Failed {
        error_code: CodemodeErrorCode::WorkerCrashed,
        ref mut message,
    } = outcome
        && !stderr_tail.is_empty()
    {
        message.push_str(": ");
        message.push_str(&stderr_tail);
    }

    let stats = BrokerStats {
        ap_calls: shared.ap_calls.load(Ordering::SeqCst),
        bytes_read: shared.read_budget.bytes_read(),
        decisions_used: shared.decisions_used.load(Ordering::SeqCst),
    };

    let envelope = match outcome {
        BrokerOutcome::Finished {
            ok: true,
            value,
            logs,
            truncated,
            ..
        } => {
            let bounded_logs = bound_logs(logs, limits.max_log_bytes);
            let (bounded_value, host_truncated, command) = match retained {
                Some((source, input)) => {
                    let (bounded_value, host_truncated) =
                        bound_value_for_output(value.clone(), limits.max_output_bytes);
                    let truncated = truncated || host_truncated;
                    let command = match command::keep(
                        &source, &input, &value, truncated, limits, &cancel, deadline,
                    )
                    .await
                    {
                        Ok(command) => {
                            if !command_survives_projection(ctx, &command) {
                                record_manifest(
                                    false,
                                    Some(CodemodeErrorCode::InvalidArgs),
                                    &[],
                                    stats,
                                );
                                return Ok(finalize_error_envelope(
                                    ctx,
                                    CodemodeErrorCode::InvalidArgs,
                                    "codemode `keep_command` cannot guarantee the verified command is unchanged by output projection; refusing without returning source or proposal".to_string(),
                                    Vec::new(),
                                    start,
                                    stats,
                                ));
                            }
                            command
                        }
                        Err((error_code, message)) => {
                            // Refusal: no source, proposal or logs leave this call.
                            record_manifest(false, Some(error_code), &[], stats);
                            return Ok(finalize_error_envelope(
                                ctx,
                                error_code,
                                message,
                                Vec::new(),
                                start,
                                stats,
                            ));
                        }
                    };
                    (bounded_value, host_truncated, Some(command))
                }
                None => {
                    let (bounded_value, host_truncated) =
                        bound_value_for_output(value, limits.max_output_bytes);
                    (bounded_value, host_truncated, None)
                }
            };
            let truncated = truncated || host_truncated;
            let collected_proposals = proposals.into_json_values();
            if !collected_proposals.is_empty() {
                // Keep the validated executable proposals on the Host-owned side-channel
                // before presentation projection/redaction mutates the preview/evidence copy.
                ctx.record_codemode_proposals(collected_proposals.clone());
            }
            record_manifest(true, None, &collected_proposals, stats);
            let mut env = json!({
                "success": true,
                "value": bounded_value,
                "logs": bounded_logs,
                "proposals": collected_proposals,
                "dispatched": false,
                "truncated": truncated,
                "stats": {
                    "elapsed_ms": start.elapsed().as_millis() as u64,
                    "ap_calls": stats.ap_calls,
                    "bytes_read": stats.bytes_read,
                    "decisions_used": stats.decisions_used,
                }
            });
            if let Some(command) = command {
                env["command"] = command;
            }
            project_and_redact_envelope(ctx, &mut env);
            env
        }
        BrokerOutcome::Finished {
            ok: false,
            error_code,
            message,
            logs,
            ..
        } => {
            // Abort-discard guarantee: drop all collected proposals on script failure.
            drop(proposals);
            let code = error_code.unwrap_or(CodemodeErrorCode::JsRuntimeError);
            record_manifest(false, Some(code), &[], stats);
            let msg = bound_error_message(
                message.unwrap_or_else(|| code.as_str().to_string()),
                limits.max_output_bytes,
            );
            let bounded_logs = bound_logs(logs, limits.max_log_bytes);
            finalize_error_envelope(ctx, code, msg, bounded_logs, start, stats)
        }
        BrokerOutcome::Failed {
            error_code,
            message,
        } => {
            // Abort-discard guarantee: drop all collected proposals on timeout/OOM/cancel/crash.
            drop(proposals);
            record_manifest(false, Some(error_code), &[], stats);
            finalize_error_envelope(ctx, error_code, message, Vec::new(), start, stats)
        }
    };

    Ok(envelope)
}

async fn dispatch_ns_request(
    shared: &BrokerShared,
    id: u64,
    op: NsOp,
    args: Value,
) -> HostToWorker {
    let err_frame = |error_code: CodemodeErrorCode, message: String| HostToWorker::NsResponse {
        id,
        result: NsResponsePayload::Error(ProtocolError {
            error_code,
            message,
        }),
    };

    if shared.cancel.is_cancelled() {
        return err_frame(
            CodemodeErrorCode::Cancelled,
            "codemode execution cancelled".to_string(),
        );
    }

    if op != NsOp::LlmDecide {
        let call_reserved =
            shared
                .ap_calls
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                    (current < shared.limits.max_calls).then_some(current + 1)
                });
        if call_reserved.is_err() {
            shared.rejected_limit_calls.fetch_add(1, Ordering::Relaxed);
            return err_frame(
                CodemodeErrorCode::CallLimit,
                format!("aP call limit ({}) exceeded", shared.limits.max_calls),
            );
        }
    }

    let permit = tokio::select! {
        () = shared.cancel.cancelled() => {
            return err_frame(
                CodemodeErrorCode::Cancelled,
                "codemode execution cancelled".to_string(),
            );
        }
        acquired = shared.semaphore.clone().acquire_owned() => match acquired {
            Ok(permit) => permit,
            Err(_) => {
                return err_frame(
                    CodemodeErrorCode::Cancelled,
                    "broker concurrency gate closed".to_string(),
                );
            }
        }
    };

    let result = tokio::select! {
        () = shared.cancel.cancelled() => Err(ProtocolError {
            error_code: CodemodeErrorCode::Cancelled,
            message: "codemode execution cancelled".to_string(),
        }),
        res = async {
            match op {
                NsOp::LlmDecide => handle_llm_decide(shared, &args).await,
                NsOp::McpReadOnly => handle_mcp_read_only(shared, &args).await,
                _ => execute_ns_op(shared, op, args).await,
            }
        } => res,
    };
    drop(permit);

    match result {
        Ok(val) => {
            let response = HostToWorker::NsResponse {
                id,
                result: NsResponsePayload::Ok(val),
            };
            let serialized_len = serde_json::to_vec(&response).map_or(usize::MAX, |v| v.len());
            if serialized_len > shared.limits.max_frame_bytes {
                shared.rejected_limit_calls.fetch_add(1, Ordering::Relaxed);
                return err_frame(
                    CodemodeErrorCode::ReadLimit,
                    format!(
                        "namespace response ({serialized_len} bytes serialized) exceeded {} byte frame limit",
                        shared.limits.max_frame_bytes
                    ),
                );
            }
            response
        }
        Err(err) => {
            if matches!(
                err.error_code,
                CodemodeErrorCode::CallLimit
                    | CodemodeErrorCode::ReadLimit
                    | CodemodeErrorCode::DecisionLimit
            ) {
                shared.rejected_limit_calls.fetch_add(1, Ordering::Relaxed);
            }
            HostToWorker::NsResponse {
                id,
                result: NsResponsePayload::Error(err),
            }
        }
    }
}

/// Build an unforgeable Host error envelope, projected and secret-redacted.
pub(super) fn finalize_error_envelope(
    ctx: &ToolContext,
    error_code: CodemodeErrorCode,
    message: String,
    logs: Vec<String>,
    start: Instant,
    stats: BrokerStats,
) -> Value {
    let bounded_message = bound_error_message(message, CodemodeLimits::MAX_OUTPUT_BYTES_CEILING);
    let mut envelope = json!({
        "success": false,
        "error_code": error_code.as_str(),
        "message": bounded_message,
        "logs": logs,
        "stats": {
            "elapsed_ms": start.elapsed().as_millis() as u64,
            "ap_calls": stats.ap_calls,
            "bytes_read": stats.bytes_read,
            "decisions_used": stats.decisions_used,
        }
    });
    if let Some(remediation) = error_code.remediation() {
        envelope["remediation"] = json!(remediation);
    }
    project_and_redact_envelope(ctx, &mut envelope);
    envelope
}

fn project_and_redact_envelope(ctx: &ToolContext, envelope: &mut Value) {
    ctx.project_value(envelope);
    redact_json_secrets(envelope);
}

/// The verified command must survive presentation projection and secret
/// redaction byte-for-byte; otherwise the returned evidence would describe a
/// different program or input than the one that actually ran.
fn command_survives_projection(ctx: &ToolContext, command: &Value) -> bool {
    let mut projected = command.clone();
    project_and_redact_envelope(ctx, &mut projected);
    projected == *command
}

fn redact_json_secrets(value: &mut Value) {
    redact_json_secrets_nested(value, true);
}

/// Only the envelope's own top-level `error_code` and `remediation` are Host
/// metadata; the same key names inside user data are ordinary data and must
/// still be redacted.
fn redact_json_secrets_nested(value: &mut Value, envelope_top: bool) {
    match value {
        Value::String(text) => *text = redact_secret_tokens(text),
        Value::Array(items) => {
            for item in items {
                redact_json_secrets_nested(item, false);
            }
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if envelope_top && matches!(key.as_str(), "error_code" | "remediation") {
                    continue;
                }
                redact_json_secrets_nested(item, false);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_skips_only_top_level_metadata_keys() {
        let mut envelope = json!({
            "error_code": "CODEMODE_INVALID_ARGS",
            "remediation": "Provide a valid `code` string.",
            "value": {
                "error_code": "sk-1234567890abcdef",
                "remediation": "sk-1234567890abcdef",
            },
        });
        redact_json_secrets(&mut envelope);
        assert_eq!(envelope["error_code"], "CODEMODE_INVALID_ARGS");
        assert_eq!(envelope["remediation"], "Provide a valid `code` string.");
        assert_eq!(envelope["value"]["error_code"], "[REDACTED]");
        assert_eq!(envelope["value"]["remediation"], "[REDACTED]");
    }

    fn command_context() -> ToolContext {
        use alan_agent_engine::Config;
        use alan_agent_engine::tools::ToolExecutionBinding;
        use std::path::PathBuf;

        ToolContext::from_binding(
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/mnt/grants/me"),
                PathBuf::from("<temp>/scratch"),
            ),
            Arc::new(Config::default()),
        )
    }

    fn verified_command(source: &str, input: Value, output: Value) -> Value {
        json!({
            "proposal": {
                "definitions": {
                    "run": {"input": "list", "output": "list", "body": {"typescript": source}}
                },
                "run": "run",
                "examples": [{"run": "run", "input": input, "want": output}],
            },
            "example": {"run": "run", "input": input, "want": output},
            "verification": {"catalog": {"run": {}}, "revision": "abc", "result": output},
            "review": "The example and input passed. Nothing is installed or saved.",
        })
    }

    #[test]
    fn verified_command_survives_projection_only_when_source_and_nested_input_are_unchanged() {
        let ctx = command_context();
        let clean = verified_command(
            "(xs: number[]): number[] => xs.filter(x => x > 1)",
            json!([1, 2, 3]),
            json!([2, 3]),
        );
        assert!(command_survives_projection(&ctx, &clean), "{clean}");

        for (source, input) in [
            ("(x: number): string => 'sk-1234567890abcdef'", json!(1)),
            ("(x: any): any => x", json!({"a": ["sk-1234567890abcdef"]})),
            (
                "(x: any): any => x",
                json!({"error_code": "sk-1234567890abcdef"}),
            ),
            (
                "(x: any): any => x",
                json!({"remediation": "sk-1234567890abcdef"}),
            ),
        ] {
            let command = verified_command(source, input.clone(), input);
            assert!(
                !command_survives_projection(&ctx, &command),
                "projection must refuse {command}"
            );
        }
    }
}
