//! Shared real-binary fixtures for Golden User Journeys (`J1`–`J5`) deterministic E2E tests.
#![allow(
    dead_code,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "shared across golden J1-J5 integration test binaries"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const MOCK_MODEL: &str = "gpt-5.4";

/// Reply returned by a scripted OpenAI Responses API handler.
#[derive(Debug, Clone)]
pub enum ResponsesReply {
    /// Stream one or more assistant text deltas and finish cleanly.
    TextChunks(Vec<String>),
    /// Emit one or more function calls.
    ToolCalls(Vec<(String, String, Value)>),
}

impl ResponsesReply {
    pub fn text(s: impl Into<String>) -> Self {
        Self::TextChunks(vec![s.into()])
    }

    fn into_http_payload(self, resp_id: &str, stream: bool) -> (&'static str, String) {
        if !stream {
            let output = match self {
                Self::TextChunks(chunks) => {
                    let full = chunks.concat();
                    vec![json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": full }]
                    })]
                }
                Self::ToolCalls(calls) => calls
                    .into_iter()
                    .map(|(call_id, name, args)| {
                        json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": name,
                            "arguments": args.to_string(),
                        })
                    })
                    .collect(),
            };
            let body = json!({
                "id": resp_id,
                "status": "completed",
                "output": output,
                "usage": { "input_tokens": 5, "output_tokens": 3, "total_tokens": 8 }
            })
            .to_string();
            return ("application/json", body);
        }

        let mut sse = String::new();
        let completed_output: Vec<Value> = match self {
            Self::TextChunks(chunks) => {
                for delta in chunks {
                    let ev = json!({
                        "type": "response.output_text.delta",
                        "delta": delta,
                    });
                    sse.push_str("data: ");
                    sse.push_str(&ev.to_string());
                    sse.push_str("\n\n");
                }
                Vec::new()
            }
            Self::ToolCalls(calls) => {
                let mut out = Vec::with_capacity(calls.len());
                for (index, (call_id, name, args)) in calls.into_iter().enumerate() {
                    let item = json!({
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": args.to_string(),
                    });
                    let ev = json!({
                        "type": "response.output_item.done",
                        "output_index": index,
                        "item": item,
                    });
                    sse.push_str("data: ");
                    sse.push_str(&ev.to_string());
                    sse.push_str("\n\n");
                    out.push(item);
                }
                out
            }
        };
        let done = json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "output": completed_output,
                "usage": { "input_tokens": 5, "output_tokens": 3, "total_tokens": 8 }
            }
        });
        sse.push_str("data: ");
        sse.push_str(&done.to_string());
        sse.push_str("\n\n");
        ("text/event-stream", sse)
    }
}

/// Multi-connection loopback OpenAI Responses API server for real-binary E2E tests.
pub struct ScriptedResponsesServer {
    pub addr: SocketAddr,
    pub requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ScriptedResponsesServer {
    pub fn start<F>(handler: F) -> Self
    where
        F: Fn(usize, &Value, &str) -> ResponsesReply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback responses server");
        listener
            .set_nonblocking(true)
            .expect("nonblocking loopback listener");
        let addr = listener.local_addr().expect("loopback local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let turn_step = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        let reqs_bg = Arc::clone(&requests);
        let stop_bg = Arc::clone(&stop);
        let step_bg = Arc::clone(&turn_step);
        let handler_bg = Arc::clone(&handler);

        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs_conn = Arc::clone(&reqs_bg);
                        let step_conn = Arc::clone(&step_bg);
                        let handler_conn = Arc::clone(&handler_bg);
                        // Handle each HTTP connection in its own thread so concurrent workstreams
                        // can genuinely overlap in-flight without head-of-line blocking.
                        std::thread::spawn(move || {
                            handle_http_connection(stream, reqs_conn, step_conn, handler_conn);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    pub fn recorded_requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for ScriptedResponsesServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_connection<F>(
    mut stream: std::net::TcpStream,
    requests: Arc<Mutex<Vec<String>>>,
    turn_step: Arc<AtomicUsize>,
    handler: Arc<F>,
) where
    F: Fn(usize, &Value, &str) -> ResponsesReply + Send + Sync + 'static,
{
    let _ = stream.set_nonblocking(false);
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut content_length = 0usize;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = val.trim().parse().unwrap_or(0);
        }
    }

    if request_line.starts_with("GET ") {
        let body = json!({ "data": [{ "id": MOCK_MODEL, "object": "model" }] }).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let body_text = String::from_utf8_lossy(&body).to_string();
    let parsed: Value = serde_json::from_str(&body_text).unwrap_or_else(|_| json!({}));
    let is_stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_memory_plan = body_text.contains("TURN-END MEMORY WRITE PLAN")
        || body_text.contains("offline memory consolidation");
    requests.lock().unwrap().push(body_text.clone());

    let (content_type, payload) = if is_memory_plan {
        ResponsesReply::text(r#"{"writes":[]}"#).into_http_payload("resp_mem", is_stream)
    } else {
        let step = turn_step.fetch_add(1, Ordering::SeqCst);
        let reply = handler(step, &parsed, &body_text);
        reply.into_http_payload(&format!("resp_{step}"), is_stream)
    };

    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Create a temporary directory outside `/tmp` and `/var/tmp` so both macOS Seatbelt and
/// Linux Landlock (which permit `/tmp` scratch writes) enforce strict `:ro` and out-of-grant
/// write denials.
pub fn tempdir_outside_tmp(prefix: &str) -> tempfile::TempDir {
    let blocked: Vec<PathBuf> = ["/tmp", "/var/tmp"]
        .into_iter()
        .map(PathBuf::from)
        .chain(std::env::var_os("TMPDIR").map(PathBuf::from))
        .flat_map(|p| [p.clone(), std::fs::canonicalize(&p).unwrap_or(p)])
        .collect();

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let cache = home.join(".cache");
        if std::fs::create_dir_all(&cache).is_ok() {
            let canonical = std::fs::canonicalize(&cache).unwrap_or(cache);
            if !blocked.iter().any(|b| canonical.starts_with(b))
                && let Ok(dir) = tempfile::Builder::new()
                    .prefix(prefix)
                    .tempdir_in(&canonical)
            {
                return dir;
            }
        }
    }
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir()
        .expect("create fallback tempdir")
}

/// Build an isolated `CARGO_BIN_EXE_alan` command using disposable home/XDG/tmp roots.
pub fn isolated_alan(home: &Path, xdg_data: &Path, tmp: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alan"));
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", xdg_data)
        .env("XDG_RUNTIME_DIR", tmp)
        .env("TMPDIR", tmp)
        .env("ALAN_NO_UPDATE_CHECK", "1")
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_CONFIG_PATH")
        .env_remove("ALAN_INSTANCE_RUNTIME_DIR")
        .env_remove("ALAN_NO_RESUME")
        .env_remove("ALAN_EXTERNAL_TRIGGER");
    cmd
}

/// Execute `alan` synchronously and assert exit code 0, returning stdout.
pub fn run_alan_ok(
    home: &Path,
    xdg_data: &Path,
    tmp: &Path,
    cwd: Option<&Path>,
    args: &[&str],
) -> String {
    let mut cmd = isolated_alan(home, xdg_data, tmp);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd.args(args).output().expect("spawn alan CLI");
    assert!(
        out.status.success(),
        "alan {args:?} failed (status={:?}):\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Configure a loopback OpenAI Responses connection as default in the isolated stores.
pub fn configure_mock_responses(home: &Path, xdg_data: &Path, tmp: &Path, addr: SocketAddr) {
    let base_setting = format!("base_url=http://{addr}/v1");
    let model_setting = format!("model={MOCK_MODEL}");
    run_alan_ok(
        home,
        xdg_data,
        tmp,
        None,
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "mock-e2e",
            "--setting",
            &base_setting,
            "--setting",
            &model_setting,
            "--credential",
            "sk-test",
        ],
    );
    run_alan_ok(
        home,
        xdg_data,
        tmp,
        None,
        &["connection", "set-secret", "mock-e2e", "--value", "sk-test"],
    );
    run_alan_ok(
        home,
        xdg_data,
        tmp,
        None,
        &["connection", "default", "set", "mock-e2e"],
    );
}

/// Save a standing host grant (`read-only` or `read-write`).
pub fn save_host_grant(
    home: &Path,
    xdg_data: &Path,
    tmp: &Path,
    grant_id: &str,
    host_path: &Path,
    access: &str,
) {
    run_alan_ok(
        home,
        xdg_data,
        tmp,
        None,
        &[
            "host",
            "grant",
            "save",
            grant_id,
            host_path.to_str().expect("utf-8 host path"),
            "--access",
            access,
        ],
    );
}

/// Guard for a live `alan host serve` child process.
pub struct HostServeGuard {
    pub runtime_dir: PathBuf,
    pub boot_id: String,
    pub root_pid: u64,
    pub pid: u32,
    stderr_log: Arc<Mutex<String>>,
    stdin: Option<std::process::ChildStdin>,
    child: Child,
}

impl HostServeGuard {
    pub fn spawn(
        home: &Path,
        xdg_data: &Path,
        tmp: &Path,
        cwd: &Path,
        extra_args: &[&str],
    ) -> Self {
        let mut cmd = isolated_alan(home, xdg_data, tmp);
        cmd.current_dir(cwd)
            .env("RUST_LOG", "warn")
            .args(["host", "serve"])
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn alan host serve");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("host serve stdout");
        let stderr = child.stderr.take().expect("host serve stderr");
        let stderr_log = Arc::new(Mutex::new(String::new()));
        let stderr_log_bg = Arc::clone(&stderr_log);
        std::thread::spawn(move || {
            let mut err_reader = BufReader::new(stderr);
            let mut buf = [0u8; 2048];
            loop {
                match err_reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = stderr_log_bg.lock().unwrap();
                        if guard.len() < 16_384 {
                            guard.push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                    }
                }
            }
        });

        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let stderr_on_fail = Arc::clone(&stderr_log);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        std::thread::sleep(Duration::from_millis(50));
                        let err_buf = stderr_on_fail.lock().unwrap().clone();
                        let _ = tx.send(Err(format!(
                            "alan host serve exited before ready; stderr={err_buf}"
                        )));
                        break;
                    }
                    Ok(_) => {
                        if line.contains("\"instance_ready\"") {
                            let _ = tx.send(Ok(line));
                            let _ = std::io::copy(&mut reader, &mut std::io::sink());
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("read stdout: {e}")));
                        break;
                    }
                }
            }
        });

        let ready_line = match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(line)) => line,
            Ok(Err(msg)) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{msg}");
            }
            Err(_) => {
                let err_buf = stderr_log.lock().unwrap().clone();
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out waiting for alan host serve instance_ready; stderr={err_buf}");
            }
        };
        let ready: Value = serde_json::from_str(ready_line.trim()).expect("parse instance_ready");
        assert_eq!(ready["type"], "instance_ready");
        Self {
            runtime_dir: PathBuf::from(ready["runtime_dir"].as_str().expect("runtime_dir")),
            boot_id: ready["boot_id"].as_str().expect("boot_id").to_string(),
            root_pid: ready["root_pid"].as_u64().expect("root_pid"),
            pid: ready["pid"].as_u64().expect("pid") as u32,
            stderr_log,
            stdin,
            child,
        }
    }

    pub fn stderr_output(&self) -> String {
        self.stderr_log.lock().unwrap().clone()
    }

    pub fn endpoint_paths(&self) -> alan_os_host::HostEndpointPaths {
        alan_os_host::HostEndpointPaths::resolve(Some(&self.runtime_dir))
            .expect("resolve host serve endpoint paths")
    }

    pub fn shutdown(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.child.try_wait().expect("try_wait host serve") {
                Some(status) => {
                    assert!(
                        status.success(),
                        "alan host serve exited with failure: {status:?}"
                    );
                    return;
                }
                None if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(30));
                }
                None => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!("alan host serve did not exit cleanly after stdin EOF");
                }
            }
        }
    }
}

impl Drop for HostServeGuard {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
