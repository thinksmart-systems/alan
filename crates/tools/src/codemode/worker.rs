//! Ephemeral native TypeScript worker process executing untrusted read-only TypeScript over stdio.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nshs::{HostError, HostModule, VmConfig};
use personal_method_command::{NativeFailure, Pure, ScriptInput, compile_async, machine};
use serde_json::Value;
use tokio::io::BufReader;
use tokio::sync::{mpsc, oneshot};
use tokio::task::LocalSet;

use super::limits::{CodemodeErrorCode, CodemodeLimits};
use super::protocol::{
    FrameReadError, FrameWriteError, HostToWorker, LOG_ENTRY_OVERHEAD_BYTES, MAX_LOG_ENTRIES, NsOp,
    NsResponsePayload, WorkerLimits, WorkerToHost, bound_error_message, bound_logs,
    bound_value_for_output, read_bounded_line, truncate_utf8_to_bytes, write_frame,
};
use super::sandbox::{WORKER_CONFINED_ARG, WORKER_SUBCOMMAND_ARG};

/// Dispatch `alan __codemode-worker` directly into the stdio worker before CLI/store startup.
///
/// Returns `Ok(true)` if the current invocation ran as a codemode worker and should exit.
pub fn maybe_run_worker() -> Result<bool> {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--offline-worker")
    {
        personal_method_command::worker();
        return Ok(true);
    }
    let is_worker = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == WORKER_SUBCOMMAND_ARG);
    if !is_worker {
        return Ok(false);
    }
    run_worker_stdio()?;
    Ok(true)
}

/// Run the synchronous entrypoint for the `codemode` worker subprocess.
pub fn run_worker_stdio() -> Result<()> {
    let confined = std::env::args_os().any(|arg| arg == WORKER_CONFINED_ARG);
    #[cfg(target_os = "linux")]
    if confined {
        alan_agent_engine::tools::apply_codemode_worker_landlock()
            .context("failed to apply codemode worker Linux Landlock confinement")?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = confined;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build codemode worker tokio runtime")?;
    let local = LocalSet::new();
    local.block_on(&runtime, run_worker_async())
}

#[derive(Default)]
struct LogBuffer {
    lines: Vec<String>,
    bytes: usize,
    max_bytes: usize,
}

impl LogBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            lines: Vec::new(),
            bytes: 0,
            max_bytes,
        }
    }

    fn push(&mut self, line: String) {
        if self.lines.len() >= MAX_LOG_ENTRIES {
            return;
        }
        let remaining = self.max_bytes.saturating_sub(self.bytes);
        if remaining < LOG_ENTRY_OVERHEAD_BYTES {
            self.bytes = self.max_bytes;
            return;
        }
        let max_content = remaining - LOG_ENTRY_OVERHEAD_BYTES;
        if line.len() <= max_content {
            self.bytes = self
                .bytes
                .saturating_add(line.len() + LOG_ENTRY_OVERHEAD_BYTES);
            self.lines.push(line);
        } else {
            let clipped = truncate_utf8_to_bytes(&line, max_content).to_string();
            self.bytes = self.max_bytes;
            self.lines.push(clipped);
        }
    }

    fn take_bounded(&mut self) -> Vec<String> {
        bound_logs(std::mem::take(&mut self.lines), self.max_bytes)
    }
}

type PendingMap = Rc<RefCell<HashMap<u64, oneshot::Sender<NsResponsePayload>>>>;

enum ScriptOutcome {
    Ok {
        value: Value,
        truncated: bool,
    },
    Err {
        error_code: CodemodeErrorCode,
        message: String,
    },
}

async fn run_worker_async() -> Result<()> {
    let mut stdin_reader = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();

    let init_line =
        match read_bounded_line(&mut stdin_reader, CodemodeLimits::DEFAULT_MAX_FRAME_BYTES).await {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(FrameReadError::TooLarge { limit }) => {
                let msg = finished_error(
                    CodemodeErrorCode::InvalidArgs,
                    format!("Init frame exceeded {limit} byte limit"),
                    Vec::new(),
                    4_096,
                );
                let _ =
                    write_frame(&mut stdout, &msg, CodemodeLimits::DEFAULT_MAX_FRAME_BYTES).await;
                return Ok(());
            }
            Err(FrameReadError::Io(err)) => return Err(err.into()),
        };

    let script = match serde_json::from_slice::<HostToWorker>(&init_line) {
        Ok(HostToWorker::Init {
            code,
            cwd,
            limits,
            pure,
            input,
        }) => WorkerScript {
            code,
            cwd,
            limits,
            pure,
            input,
        },
        Ok(HostToWorker::NsResponse { .. }) => {
            let msg = finished_error(
                CodemodeErrorCode::InvalidArgs,
                "Expected Init frame before NsResponse".to_string(),
                Vec::new(),
                4_096,
            );
            let _ = write_frame(&mut stdout, &msg, CodemodeLimits::DEFAULT_MAX_FRAME_BYTES).await;
            return Ok(());
        }
        Err(err) => {
            let msg = finished_error(
                CodemodeErrorCode::InvalidArgs,
                format!("Invalid Init frame: {err}"),
                Vec::new(),
                4_096,
            );
            let _ = write_frame(&mut stdout, &msg, CodemodeLimits::DEFAULT_MAX_FRAME_BYTES).await;
            return Ok(());
        }
    };

    let max_frame_bytes = script.limits.max_frame_bytes.max(64 * 1024);
    let max_message_bytes = script.limits.max_output_bytes.min(max_frame_bytes / 4);
    let (tx_out, mut rx_out) = mpsc::channel::<WorkerToHost>(64);
    let writer_handle = tokio::task::spawn_local(async move {
        while let Some(frame) = rx_out.recv().await {
            match write_frame(&mut stdout, &frame, max_frame_bytes).await {
                Ok(()) => {}
                Err(FrameWriteError::TooLarge { .. }) => {
                    if let WorkerToHost::Finished { error_code, .. } = frame {
                        let fallback = finished_error(
                            error_code.unwrap_or(CodemodeErrorCode::JsRuntimeError),
                            "codemode result exceeded worker frame limit".to_string(),
                            Vec::new(),
                            512,
                        );
                        let _ = write_frame(&mut stdout, &fallback, max_frame_bytes).await;
                    }
                    break;
                }
                Err(FrameWriteError::Serialize(_) | FrameWriteError::Io(_)) => break,
            }
        }
    });

    let pending: PendingMap = Rc::new(RefCell::new(HashMap::new()));
    let cancelled = Arc::new(AtomicBool::new(false));
    let reader_pending = Rc::clone(&pending);
    let reader_cancelled = Arc::clone(&cancelled);
    let reader_handle = tokio::task::spawn_local(async move {
        loop {
            match read_bounded_line(&mut stdin_reader, max_frame_bytes).await {
                Ok(Some(line)) => {
                    if let Ok(HostToWorker::NsResponse { id, result }) =
                        serde_json::from_slice::<HostToWorker>(&line)
                    {
                        let waiter = reader_pending.borrow_mut().remove(&id);
                        if let Some(tx) = waiter {
                            let _ = tx.send(result);
                        }
                    }
                }
                Ok(None) | Err(_) => {
                    reader_cancelled.store(true, Ordering::SeqCst);
                    reader_pending.borrow_mut().clear();
                    break;
                }
            }
        }
    });

    let logs = Rc::new(RefCell::new(LogBuffer::new(script.limits.max_log_bytes)));
    let outcome = execute_script(
        script,
        tx_out.clone(),
        Rc::clone(&pending),
        Rc::clone(&logs),
        Arc::clone(&cancelled),
    )
    .await;

    reader_handle.abort();
    pending.borrow_mut().clear();

    let final_logs = logs.borrow_mut().take_bounded();
    let finished = match outcome {
        ScriptOutcome::Ok { value, truncated } => WorkerToHost::Finished {
            ok: true,
            value,
            error_code: None,
            message: None,
            logs: final_logs,
            truncated,
        },
        ScriptOutcome::Err {
            error_code,
            message,
        } => finished_error(error_code, message, final_logs, max_message_bytes),
    };

    let _ = tx_out.send(finished).await;
    drop(tx_out);
    let _ = writer_handle.await;
    Ok(())
}

fn finished_error(
    error_code: CodemodeErrorCode,
    message: String,
    logs: Vec<String>,
    max_message_bytes: usize,
) -> WorkerToHost {
    WorkerToHost::Finished {
        ok: false,
        value: Value::Null,
        error_code: Some(error_code),
        message: Some(bound_error_message(message, max_message_bytes)),
        logs,
        truncated: false,
    }
}

struct WorkerScript {
    code: String,
    cwd: String,
    limits: WorkerLimits,
    pure: bool,
    input: Value,
}

fn failed(error_code: CodemodeErrorCode, message: impl Into<String>) -> ScriptOutcome {
    ScriptOutcome::Err {
        error_code,
        message: message.into(),
    }
}

fn outcome(result: Result<Value, NativeFailure>, limit: usize) -> ScriptOutcome {
    use CodemodeErrorCode as Code;
    match result {
        Ok(value) => {
            let (value, truncated) = bound_value_for_output(value, limit);
            ScriptOutcome::Ok { value, truncated }
        }
        Err(NativeFailure::Compile(err)) => failed(
            if err.code.starts_with("NSHS2") {
                Code::TypeError
            } else {
                Code::JsSyntaxError
            },
            err.to_string(),
        ),
        Err(NativeFailure::Stopped) => failed(Code::Timeout, "Execution budget exceeded"),
        Err(NativeFailure::Heap) => failed(Code::MemoryLimit, "Worker heap limit exceeded"),
        Err(NativeFailure::Runtime) => failed(Code::JsRuntimeError, "TypeScript evaluation failed"),
    }
}

async fn execute_script(
    script: WorkerScript,
    tx_out: mpsc::Sender<WorkerToHost>,
    pending: PendingMap,
    logs: Rc<RefCell<LogBuffer>>,
    cancelled: Arc<AtomicBool>,
) -> ScriptOutcome {
    let limits = script.limits;
    let duration = Duration::from_millis(limits.cpu_ms);
    let deadline = Instant::now() + duration;
    let stop_flag = cancelled.clone();
    let stop = move || {
        (stop_flag.load(Ordering::Relaxed) || Instant::now() >= deadline)
            .then(|| "Stopped".to_owned())
    };
    if script.pure {
        if !super::precise(&script.input) {
            return failed(
                CodemodeErrorCode::InvalidArgs,
                "Pure input must use safe integers",
            );
        }
        let result =
            Pure::compile(ScriptInput::PureFunction, &script.code, None).and_then(|code| {
                code.run(&script.input, limits.memory_bytes, limits.stack_bytes, stop)
            });
        return outcome(result, limits.max_output_bytes);
    }
    let source = match compile_async(&script.code, include_str!("api.ts")) {
        Ok(src) => src,
        Err(e) => return outcome(Err(NativeFailure::Compile(e)), 0),
    };
    let mut vm = match machine(
        VmConfig {
            max_heap: Some(limits.memory_bytes),
            interruptible: true,
            host_runs_jobs: true,
            ..Default::default()
        },
        limits.stack_bytes,
    ) {
        Ok(vm) => vm,
        Err(e) => return outcome(Err(e.into()), 0),
    };
    vm.set_watch(stop);
    let errors = Rc::new(RefCell::new(HashMap::new()));
    let faults = errors.clone();
    let next_id = Cell::new(1_u64);
    let request = move |name: String, encoded: String| {
        let tx_out = tx_out.clone();
        let pending = pending.clone();
        let errors = errors.clone();
        let id = next_id.get();
        next_id.set(id + 1);
        async move {
            let op =
                NsOp::parse(&name).ok_or_else(|| HostError::type_error("Unknown operation"))?;
            let args = serde_json::from_str(&encoded)
                .map_err(|_| HostError::type_error("Invalid request"))?;
            let (tx, rx) = oneshot::channel();
            pending.borrow_mut().insert(id, tx);
            let frame = WorkerToHost::NsRequest { id, op, args };
            if tx_out.send(frame).await.is_err() {
                pending.borrow_mut().remove(&id);
                return Err(HostError::msg("Host disconnected"));
            }
            let response = rx.await.map_err(|_| HostError::msg("Host disconnected"))?;
            let reply = match response {
                NsResponsePayload::Ok(value) => serde_json::json!({"ok": value}),
                NsResponsePayload::Error(err) => {
                    let reply = serde_json::json!({"error": {
                        "id": id, "code": err.error_code.as_str(), "message": err.message
                    }});
                    errors.borrow_mut().insert(id, err);
                    reply
                }
            };
            Ok(reply.to_string())
        }
    };
    let broker = HostModule::new("host:alan")
        .func("cwd", move || script.cwd.clone())
        .func("writeLog", move |line: String| logs.borrow_mut().push(line))
        .async_func("request", request);
    let result = Rc::new(RefCell::new(None));
    let sink = result.clone();
    let broker = broker.func("finish", move |value: String, fault: i32| {
        sink.borrow_mut().replace((value, fault));
    });
    let run = async {
        vm.register_module(broker)?;
        vm.load("main.ts", &source)?;
        // poll_pending can return Pending after microtasks have settled
        // the root promise. Drop losing requests when the root is done.
        std::future::poll_fn(|cx| {
            use std::task::Poll;
            let idle = vm.poll_pending(cx)?;
            if result.borrow().is_some() || cancelled.load(Ordering::Relaxed) {
                return Poll::Ready(Ok::<_, nshs::Error>(()));
            }
            if idle.is_ready()
                && let Some(err) = vm.unhandled_rejection()
            {
                return Poll::Ready(Err(err));
            }
            // An idle VM may have an unresolved root with no producer.
            // The outer deadline still applies.
            Poll::Pending
        })
        .await?;
        Ok::<_, NativeFailure>(())
    };
    let completion = tokio::time::timeout_at(deadline.into(), run).await;
    if cancelled.load(Ordering::Relaxed) {
        return failed(CodemodeErrorCode::Cancelled, "Execution cancelled");
    }
    if Instant::now() >= deadline || completion.is_err() {
        return failed(CodemodeErrorCode::Timeout, "Execution timed out");
    }
    if let Ok(Err(err)) = completion {
        return outcome(Err(err), 0);
    }
    // Only a rejection issued by the broker can supply a host error code.
    let Some((value, id)) = result.borrow_mut().take() else {
        return failed(
            CodemodeErrorCode::JsRuntimeError,
            "Unsettled script promise",
        );
    };
    if id < 0 {
        // finished_error bounds this diagnostic before it leaves the worker.
        return failed(CodemodeErrorCode::JsRuntimeError, value);
    }
    if let Ok(id) = u64::try_from(id)
        && let Some(err) = faults.borrow_mut().remove(&id)
    {
        return failed(err.error_code, err.message);
    }
    outcome(
        serde_json::from_str(&value).map_err(|_| NativeFailure::Runtime),
        limits.max_output_bytes,
    )
}
