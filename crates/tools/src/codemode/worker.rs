//! Ephemeral QuickJS worker process executing untrusted read-only JavaScript over stdio.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rquickjs::context::EvalOptions;
use rquickjs::prelude::Async;
use rquickjs::{
    AsyncContext, AsyncRuntime, CaughtError, Ctx, Error as JsError, Exception, Function, Promise,
    Value as JsValue,
};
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

/// In-VM JS hardening prelude modeled on `nsh-js/src/sandbox.rs`:
/// disables `eval` and all `Function` constructors and freezes shared prototypes
/// with override-mistake-safe accessors.
const HARDEN_PRELUDE: &str = include_str!("harden.js");

/// Installs the frozen global `alan` read-only namespace API without exposing internal bridges.
const INSTALL_ALAN_API: &str = r#"
((nsCall, logPush, initialCwd) => {
  const ns = Object.freeze({
    cwd() {
      return initialCwd;
    },
    stat(path) {
      if (typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.stat(path) expects a string path"));
      }
      return nsCall("stat", JSON.stringify({ path }));
    },
    list(path) {
      if (path !== undefined && path !== null && typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.list(path?) expects an optional string path"));
      }
      return nsCall("list", JSON.stringify(path == null ? {} : { path }));
    },
    read(path, opts) {
      if (typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.read(path, opts?) expects a string path"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.read opts must be an object"));
      }
      return nsCall("read", JSON.stringify({ path, opts: opts ?? {} }));
    },
    async readJson(path, opts) {
      if (typeof path !== "string") {
        throw new TypeError("alan.ns.readJson(path, opts?) expects a string path");
      }
      const raw = await ns.read(path, opts);
      return JSON.parse(raw);
    },
    glob(pattern, opts) {
      if (typeof pattern !== "string") {
        return Promise.reject(new TypeError("alan.ns.glob(pattern, opts?) expects a string pattern"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.glob opts must be an object"));
      }
      return nsCall("glob", JSON.stringify({ pattern, opts: opts ?? {} }));
    },
    grep(pattern, opts) {
      if (typeof pattern !== "string") {
        return Promise.reject(new TypeError("alan.ns.grep(pattern, opts?) expects a string pattern"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.grep opts must be an object"));
      }
      return nsCall("grep", JSON.stringify({ pattern, opts: opts ?? {} }));
    },
  });
  const formatArg = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack || value.message || String(value);
    try {
      const encoded = JSON.stringify(value);
      return encoded === undefined ? String(value) : encoded;
    } catch {
      return String(value);
    }
  };
  const alanObj = Object.freeze({
    ns,
    log(...args) {
      logPush(args.map(formatArg).join(" "));
    },
  });
  const consoleObj = Object.freeze({
    log: alanObj.log,
    info: alanObj.log,
    warn: alanObj.log,
    error: alanObj.log,
  });
  Object.defineProperty(globalThis, "alan", {
    value: alanObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
  Object.defineProperty(globalThis, "console", {
    value: consoleObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
})
"#;

/// Shared pure function evaluator and value contract with `check_command`.
const PURE_INVOKE_JS: &str = include_str!("invoke.js");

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

async fn execute_script(
    script: WorkerScript,
    tx_out: mpsc::Sender<WorkerToHost>,
    pending: PendingMap,
    logs: Rc<RefCell<LogBuffer>>,
    cancelled: Arc<AtomicBool>,
) -> ScriptOutcome {
    let limits = script.limits;
    let runtime = match AsyncRuntime::new() {
        Ok(rt) => rt,
        Err(err) => {
            return ScriptOutcome::Err {
                error_code: CodemodeErrorCode::WorkerCrashed,
                message: format!("failed to initialize QuickJS runtime: {err}"),
            };
        }
    };
    runtime.set_memory_limit(limits.memory_bytes).await;
    runtime.set_max_stack_size(limits.stack_bytes).await;

    let timed_out = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + Duration::from_millis(limits.cpu_ms);
    let timed_out_cb = Arc::clone(&timed_out);
    let cancelled_cb = Arc::clone(&cancelled);
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            if cancelled_cb.load(Ordering::Relaxed) {
                return true;
            }
            if Instant::now() >= deadline {
                timed_out_cb.store(true, Ordering::Relaxed);
                return true;
            }
            false
        })))
        .await;

    let context = match AsyncContext::full(&runtime).await {
        Ok(ctx) => ctx,
        Err(err) => {
            return ScriptOutcome::Err {
                error_code: CodemodeErrorCode::MemoryLimit,
                message: format!("failed to initialize QuickJS context: {err}"),
            };
        }
    };

    let next_id = Rc::new(Cell::new(1u64));
    let exec_fut = context.async_with(async |ctx| {
        run_in_js_context(
            ctx,
            &script,
            tx_out,
            pending,
            next_id,
            logs,
            Arc::clone(&timed_out),
            Arc::clone(&cancelled),
        )
        .await
    });

    let outcome = match tokio::time::timeout(Duration::from_millis(limits.cpu_ms), exec_fut).await {
        Ok(outcome) => outcome,
        Err(_) => {
            timed_out.store(true, Ordering::SeqCst);
            ScriptOutcome::Err {
                error_code: CodemodeErrorCode::Timeout,
                message: format!("codemode script exceeded {}ms timeout", limits.cpu_ms),
            }
        }
    };

    drop(context);
    runtime.run_gc().await;
    drop(runtime);
    outcome
}

#[allow(
    clippy::too_many_arguments,
    reason = "QuickJS context runner keeps all single-thread worker channels explicit without an intermediate wrapper"
)]
async fn run_in_js_context<'js>(
    ctx: Ctx<'js>,
    script: &WorkerScript,
    tx_out: mpsc::Sender<WorkerToHost>,
    pending: PendingMap,
    next_id: Rc<Cell<u64>>,
    logs: Rc<RefCell<LogBuffer>>,
    timed_out: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
) -> ScriptOutcome {
    let code = &script.code;
    let cwd = &script.cwd;
    let limits = script.limits;
    let pure = script.pure;
    let input = &script.input;
    // Plain Rust string key (never capture a QuickJS handle/Symbol inside a host
    // closure, which would retain a Ctx reference cycle and prevent JS_FreeContext).
    let broker_code_key = format!(
        "__alan_broker_err_{:x}_{:x}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    );
    let key_for_ns = broker_code_key.clone();
    let ns_call_fn = match Function::new(
        ctx.clone(),
        Async(move |ctx: Ctx<'js>, op_name: String, args_json: String| {
            let tx_out = tx_out.clone();
            let pending = Rc::clone(&pending);
            let next_id = Rc::clone(&next_id);
            let key_for_ns = key_for_ns.clone();
            async move {
                let Some(op) = NsOp::parse(&op_name) else {
                    return Err(Exception::throw_type(
                        &ctx,
                        &format!("unsupported namespace operation `{op_name}`"),
                    ));
                };
                let args: Value = serde_json::from_str(&args_json)
                    .map_err(|err| Exception::throw_type(&ctx, &format!("invalid args: {err}")))?;

                let id = next_id.get();
                next_id.set(id.saturating_add(1));
                let (resp_tx, resp_rx) = oneshot::channel();
                pending.borrow_mut().insert(id, resp_tx);

                if tx_out
                    .send(WorkerToHost::NsRequest { id, op, args })
                    .await
                    .is_err()
                {
                    pending.borrow_mut().remove(&id);
                    return Err(Exception::throw_message(
                        &ctx,
                        "Host broker closed namespace request channel",
                    ));
                }

                match resp_rx.await {
                    Ok(NsResponsePayload::Ok(val)) => {
                        let encoded = serde_json::to_vec(&val).map_err(|err| {
                            Exception::throw_message(&ctx, &format!("encode response: {err}"))
                        })?;
                        ctx.json_parse(encoded)
                    }
                    Ok(NsResponsePayload::Error(proto_err)) => {
                        let ex = Exception::from_message(ctx.clone(), &proto_err.message)?;
                        let _ = ex.as_object().set("code", proto_err.error_code.as_str());
                        let _ = ex
                            .as_object()
                            .set(key_for_ns.as_str(), proto_err.error_code.as_str());
                        Err(ex.throw())
                    }
                    Err(_) => Err(Exception::throw_message(
                        &ctx,
                        "Host broker closed namespace response channel",
                    )),
                }
            }
        }),
    ) {
        Ok(f) => f,
        Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
    };

    let log_push_fn = match Function::new(ctx.clone(), move |line: String| {
        logs.borrow_mut().push(line);
    }) {
        Ok(f) => f,
        Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
    };

    if !pure {
        let installer: Function<'js> = match ctx.eval(INSTALL_ALAN_API) {
            Ok(f) => f,
            Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
        };
        if let Err(err) = installer.call::<_, ()>((ns_call_fn, log_push_fn, cwd.to_string())) {
            return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled);
        }
    }

    // Harden built-in prototypes and remove eval/Function constructors BEFORE compiling or
    // evaluating any user code.
    if let Err(err) = ctx.eval::<(), _>(HARDEN_PRELUDE) {
        return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled);
    }

    if pure {
        // Keep the saved pure compute free of namespace, clock and randomness.
        if !super::precise(input) {
            return ScriptOutcome::Err {
                error_code: CodemodeErrorCode::InvalidArgs,
                message: "Pure input must use safe integers".to_string(),
            };
        }
        let invoke: Function<'js> = match ctx.eval(PURE_INVOKE_JS) {
            Ok(f) => f,
            Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
        };
        let no_imports: Function<'js> = match ctx.eval(
            "() => { throw new TypeError('Imports are not available in a one-off pure run'); }",
        ) {
            Ok(f) => f,
            Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
        };
        let wrapped = format!("(\n{code}\n)");
        let object_guard = format!("({{ __alan_pure__: (\n{code}\n) }})");
        let array_guard = format!("[(\n{code}\n)]");
        for candidate in [&wrapped, &object_guard, &array_guard] {
            if let Err(err) = ctx.compile(candidate.as_bytes(), "<codemode>", true) {
                return classify_js_error(&ctx, err, true, None, &timed_out, &cancelled);
            }
        }
        let mut eval_opts = EvalOptions::default();
        eval_opts.global = true;
        eval_opts.strict = true;
        eval_opts.filename = Some("<codemode>".to_string());
        let user_fn: Function<'js> = match ctx.eval_with_options(wrapped, eval_opts) {
            Ok(f) => f,
            Err(err) => return classify_js_error(&ctx, err, true, None, &timed_out, &cancelled),
        };
        let input_json = serde_json::to_string(input).unwrap_or_else(|_| "null".to_string());
        let encoded: String = match invoke.call((user_fn, input_json, no_imports)) {
            Ok(s) => s,
            Err(err) => return classify_js_error(&ctx, err, false, None, &timed_out, &cancelled),
        };
        return match serde_json::from_str::<Value>(&encoded) {
            Ok(value) => {
                let (bounded, truncated) = bound_value_for_output(value, limits.max_output_bytes);
                ScriptOutcome::Ok {
                    value: bounded,
                    truncated,
                }
            }
            Err(err) => ScriptOutcome::Err {
                error_code: CodemodeErrorCode::JsRuntimeError,
                message: format!("failed to parse pure result: {err}"),
            },
        };
    }

    // Compile-only structural validation across three incompatible surrounding grammars
    // (parenthesized arrow, class method, object method). Any premature `}` closing the
    // function body has an empty intersection of valid follow tokens across all three
    // contexts, preventing wrapper breakouts without executing any code.
    let wrapped = format!("(async () => {{\n{code}\n}})");
    let class_guard = format!("class __AlanCodemodeGuard {{ async __m__() {{\n{code}\n}} }}");
    let object_guard = format!("({{ async __m__() {{\n{code}\n}} }})");
    for candidate in [&wrapped, &class_guard, &object_guard] {
        if let Err(err) = ctx.compile(candidate.as_bytes(), "<codemode>", true) {
            return classify_js_error(&ctx, err, true, None, &timed_out, &cancelled);
        }
    }

    let mut eval_opts = EvalOptions::default();
    eval_opts.global = true;
    eval_opts.strict = true;
    eval_opts.filename = Some("<codemode>".to_string());
    let user_fn: Function<'js> = match ctx.eval_with_options(wrapped, eval_opts) {
        Ok(f) => f,
        Err(err) => return classify_js_error(&ctx, err, true, None, &timed_out, &cancelled),
    };

    let promise: Promise<'js> = match user_fn.call(()) {
        Ok(p) => p,
        Err(err) => {
            return classify_js_error(
                &ctx,
                err,
                false,
                Some(broker_code_key.as_str()),
                &timed_out,
                &cancelled,
            );
        }
    };

    let js_value: JsValue<'js> = match promise.into_future::<JsValue<'js>>().await {
        Ok(v) => v,
        Err(err) => {
            return classify_js_error(
                &ctx,
                err,
                false,
                Some(broker_code_key.as_str()),
                &timed_out,
                &cancelled,
            );
        }
    };

    serialize_js_return(
        &ctx,
        js_value,
        limits.max_output_bytes,
        &timed_out,
        &cancelled,
    )
}

fn serialize_js_return<'js>(
    ctx: &Ctx<'js>,
    value: JsValue<'js>,
    max_output_bytes: usize,
    timed_out: &AtomicBool,
    cancelled: &AtomicBool,
) -> ScriptOutcome {
    if value.is_undefined() {
        return ScriptOutcome::Ok {
            value: Value::Null,
            truncated: false,
        };
    }

    let json_text = match ctx.json_stringify(value) {
        Ok(Some(js_str)) => match js_str.to_string() {
            Ok(s) => s,
            Err(err) => return classify_js_error(ctx, err, false, None, timed_out, cancelled),
        },
        Ok(None) => {
            return ScriptOutcome::Ok {
                value: Value::Null,
                truncated: false,
            };
        }
        Err(err) => return classify_js_error(ctx, err, false, None, timed_out, cancelled),
    };

    if json_text.len() > max_output_bytes {
        let parsed_or_raw =
            serde_json::from_str::<Value>(&json_text).unwrap_or(Value::String(json_text));
        let (bounded, truncated) = bound_value_for_output(parsed_or_raw, max_output_bytes);
        return ScriptOutcome::Ok {
            value: bounded,
            truncated,
        };
    }

    match serde_json::from_str::<Value>(&json_text) {
        Ok(val) => ScriptOutcome::Ok {
            value: val,
            truncated: false,
        },
        Err(err) => ScriptOutcome::Err {
            error_code: CodemodeErrorCode::JsRuntimeError,
            message: format!("failed to parse serialized return value: {err}"),
        },
    }
}

fn classify_js_error<'js>(
    ctx: &Ctx<'js>,
    err: JsError,
    is_compile_phase: bool,
    broker_code_key: Option<&str>,
    timed_out: &AtomicBool,
    cancelled: &AtomicBool,
) -> ScriptOutcome {
    if cancelled.load(Ordering::Relaxed) {
        return ScriptOutcome::Err {
            error_code: CodemodeErrorCode::Cancelled,
            message: "codemode execution cancelled".to_string(),
        };
    }
    if timed_out.load(Ordering::Relaxed) {
        return ScriptOutcome::Err {
            error_code: CodemodeErrorCode::Timeout,
            message: "codemode script exceeded execution timeout".to_string(),
        };
    }

    match CaughtError::catch(ctx, Err::<(), _>(err)) {
        Ok(()) => ScriptOutcome::Err {
            error_code: CodemodeErrorCode::JsRuntimeError,
            message: "unknown JavaScript error".to_string(),
        },
        Err(CaughtError::Error(JsError::Allocation)) => ScriptOutcome::Err {
            error_code: CodemodeErrorCode::MemoryLimit,
            message: "QuickJS memory limit exceeded".to_string(),
        },
        Err(CaughtError::Error(other)) => {
            let message = other.to_string();
            let error_code = if is_oom_message(&message) {
                CodemodeErrorCode::MemoryLimit
            } else if is_compile_phase {
                CodemodeErrorCode::JsSyntaxError
            } else {
                CodemodeErrorCode::JsRuntimeError
            };
            ScriptOutcome::Err {
                error_code,
                message,
            }
        }
        Err(CaughtError::Exception(ex)) => {
            let name = ex
                .as_object()
                .get::<_, Option<String>>("name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Error".to_string());
            let raw_message = ex.message().unwrap_or_default();
            let stack = ex.stack().unwrap_or_default();
            let broker_code = broker_code_key.and_then(|key| {
                ex.as_object()
                    .get::<_, Option<String>>(key)
                    .ok()
                    .flatten()
                    .and_then(|s| CodemodeErrorCode::from_code_str(&s))
            });

            let error_code = if let Some(code) = broker_code {
                code
            } else if is_oom_message(&raw_message) {
                CodemodeErrorCode::MemoryLimit
            } else if name == "InternalError"
                && raw_message.to_ascii_lowercase().contains("interrupted")
            {
                if cancelled.load(Ordering::Relaxed) {
                    CodemodeErrorCode::Cancelled
                } else {
                    CodemodeErrorCode::Timeout
                }
            } else if is_compile_phase && name == "SyntaxError" {
                CodemodeErrorCode::JsSyntaxError
            } else {
                CodemodeErrorCode::JsRuntimeError
            };

            let mut message = if raw_message.is_empty() {
                name
            } else {
                format!("{name}: {raw_message}")
            };
            let stack_trimmed = stack.trim();
            if !stack_trimmed.is_empty() && broker_code.is_none() {
                let clipped_stack = truncate_utf8_to_bytes(stack_trimmed, 1024);
                message.push('\n');
                message.push_str(clipped_stack);
            }

            ScriptOutcome::Err {
                error_code,
                message,
            }
        }
        Err(CaughtError::Value(val)) => {
            let message = ctx
                .json_stringify(val)
                .ok()
                .flatten()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| "JavaScript threw a non-Error value".to_string());
            let error_code = if is_oom_message(&message) {
                CodemodeErrorCode::MemoryLimit
            } else {
                CodemodeErrorCode::JsRuntimeError
            };
            ScriptOutcome::Err {
                error_code,
                message,
            }
        }
    }
}

fn is_oom_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("out of memory") || lower.contains("allocation failed")
}
