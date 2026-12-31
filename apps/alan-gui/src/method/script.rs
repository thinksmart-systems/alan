//! Offline Code Mode. Only explicit, revision-checked imports cross the
//! worker channel. No namespace client, wall clock or persistent TypeScript state.
use super::{
    program::{Kind, LIMIT},
    typescript::{ScriptInput, compile_script},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    time::Instant,
};

type Result<T> = std::result::Result<T, &'static str>;
const FRAME: usize = LIMIT * 3;
// The engine polls the interrupt handler once per fixed slice of bytecode, so
// counting polls bounds executed TypeScript work instead of wall time. A loaded
// machine descheduling the worker cannot consume a script's budget, while a
// pure busy loop still stops after a bounded amount of work.
const TICKS: u32 = 10_000;

// A socket timeout means the shared evaluation deadline expired, not a
// malformed script; keep the two outcomes distinguishable.
fn io_error(e: &io::Error) -> &'static str {
    if matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ) {
        "limit"
    } else {
        "typescript"
    }
}

fn line(input: impl BufRead) -> Result<String> {
    let mut s = String::new();
    input
        .take(FRAME as u64)
        .read_line(&mut s)
        .map_err(|e| io_error(&e))?;
    if !s.ends_with('\n') {
        return Err("typescript");
    }
    Ok(s)
}

fn reply(v: &Value) -> Option<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{v}").ok()?;
    out.flush().ok()
}

pub fn worker() {
    use rquickjs::{Context, Function, Runtime};
    fn run(code: &str, input: &Value) -> Option<Value> {
        let rt = Runtime::new().ok()?;
        rt.set_memory_limit(8 << 20);
        rt.set_max_stack_size(256 << 10);
        // Only executed TypeScript counts against the per-script interrupt
        // budget. Time blocked waiting for an allowed nested helper is charged
        // to the aggregate deadline on the host side instead.
        let ticks = Cell::new(0u32);
        rt.set_interrupt_handler(Some(Box::new(move || {
            let n = ticks.get() + 1;
            ticks.set(n);
            n > TICKS
        })));
        let ctx = Context::full(&rt).ok()?;
        ctx.with(|ctx| {
            ctx.eval::<(), _>(include_str!(
                "../../../../crates/tools/src/codemode/harden.js"
            ))
            .ok()?;
            let import = Function::new(
                ctx.clone(),
                |name: String, bytes: String| -> Option<String> {
                    let value: Value = serde_json::from_str(&bytes).ok()?;
                    reply(&json!({"call":name,"input":value}))?;
                    line(io::stdin().lock()).ok()
                },
            )
            .ok()?;
            let invoke: Function = ctx
                .eval(include_str!(
                    "../../../../crates/tools/src/codemode/invoke.js"
                ))
                .ok()?;
            let f: Function = ctx.eval(code).ok()?;
            let answer: String = invoke.call((f, input.to_string(), import)).ok()?;
            serde_json::from_str(&answer).ok()
        })
    }
    // The budget owns this worker. Keep only checked code across rows,
    // never QuickJS objects, inputs, bindings, or a live execution context.
    let mut cache = std::collections::HashMap::new();
    while let Ok(request) = line(io::stdin().lock()) {
        let Ok((source, kinds, input)) =
            serde_json::from_str::<(String, (Kind, Kind), Value)>(&request)
        else {
            break;
        };
        let key = (source, kinds);
        let code = match cache.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let form = ScriptInput::Command {
                    input: kinds.0,
                    output: kinds.1,
                };
                match compile_script(form, &e.key().0) {
                    Ok(checked) => e.insert(checked),
                    Err(err) => {
                        let _ = reply(&json!({"line":err.line, "column":err.column}));
                        break;
                    }
                }
            }
        };
        let Some(result) = run(code, &input) else {
            break;
        };
        if reply(&json!({"result":result})).is_none() {
            break;
        }
    }
}

// One process per active TypeScript frame, reused across rows within one budget.
// A fresh VM per invocation prevents prototypes or globals carrying over.
pub(super) struct Worker(Child, BufReader<UnixStream>, Option<(u32, u32)>);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Worker {
    pub fn start() -> io::Result<Self> {
        if !cfg!(target_os = "macos") {
            return Err(io::Error::other("No confined TypeScript worker"));
        }
        let exe = std::env::current_exe()?.canonicalize()?;
        #[cfg(test)]
        let helper = std::env::var_os("ALAN_TEST_GUI_BIN");
        #[cfg(test)]
        let exe = match &helper {
            Some(p) => std::path::PathBuf::from(p).canonicalize()?,
            None => exe,
        };
        let (host, guest) = UnixStream::pair()?;
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.env_clear()
            .current_dir("/")
            .arg("-D")
            .arg(format!("WORKER={}", exe.display()))
            .args(["-p", include_str!("worker.sb")])
            .arg(exe)
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(guest.try_clone()?)))
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(guest)))
            .stderr(Stdio::null());
        #[cfg(test)]
        if helper.is_none() {
            cmd.args([
                "--ignored",
                "--nocapture",
                "--test-threads=1",
                "script::worker_entry",
            ])
            .env("ALAN_TEST_WORKER", "1");
            host.set_read_timeout(Some(std::time::Duration::from_secs(1)))?;
            let mut w = Self(cmd.spawn()?, BufReader::new(host), None);
            for _ in 0..8 {
                if line(&mut w.1).map_err(io::Error::other)?.trim() == "READY" {
                    return Ok(w);
                }
            }
            return Err(io::Error::other("worker failed to start"));
        }
        Ok(Self(
            cmd.arg("--offline-worker").spawn()?,
            BufReader::new(host),
            None,
        ))
    }

    pub fn position(&self) -> Option<(u32, u32)> {
        self.2
    }
    pub fn run(
        &mut self,
        code: &str,
        kinds: (Kind, Kind),
        input: &Value,
        deadline: Instant,
        mut call: impl FnMut(&str, &Value) -> Result<Value>,
    ) -> Result<Value> {
        let mut send = json!([code, kinds, input]);
        loop {
            if !precise(&send) {
                return Err("precision");
            }
            let time = deadline
                .checked_duration_since(Instant::now())
                .ok_or("limit")?;
            if time.is_zero() {
                return Err("limit");
            }
            let socket = self.1.get_mut();
            socket
                .set_write_timeout(Some(time))
                .map_err(|_| "typescript")?;
            socket
                .set_read_timeout(Some(time))
                .map_err(|_| "typescript")?;
            let msg = send.to_string();
            if msg.len() >= FRAME {
                return Err("limit");
            }
            writeln!(socket, "{msg}").map_err(|e| io_error(&e))?;
            let mut frame: Value =
                serde_json::from_str(&line(&mut self.1)?).map_err(|_| "typescript")?;
            if let (Some(line), Some(column)) = (frame["line"].as_u64(), frame["column"].as_u64()) {
                self.2 = Some((
                    u32::try_from(line).map_err(|_| "typescript")?,
                    u32::try_from(column).map_err(|_| "typescript")?,
                ));
                return Err("typescript");
            }
            if let Some(out) = frame.get_mut("result") {
                return Ok(out.take());
            }
            send = call(frame["call"].as_str().ok_or("typescript")?, &frame["input"])?;
        }
    }
}

// JSON numbers enter TypeScript only if they survive the round trip.
fn precise(v: &Value) -> bool {
    match v {
        Value::Array(xs) => xs.iter().all(precise),
        Value::Object(m) => m.values().all(precise),
        Value::Number(n) => n.as_i64().is_some_and(|i| i.unsigned_abs() < 1 << 53),
        _ => true,
    }
}

// Unit tests run the same worker inside the same sandbox with libtest's
// entry point, including in clean builds where the app isn't installed.
#[test]
#[ignore = "child of a confined command evaluator"]
fn worker_entry() {
    if std::env::var_os("ALAN_TEST_WORKER").is_some() {
        println!("\nREADY");
        io::stdout().flush().unwrap();
        worker();
    }
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Function, Runtime};

    #[test]
    fn shared_invoke_enforces_command_value_contract() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            let invoke: Function = ctx
                .eval(include_str!(
                    "../../../../crates/tools/src/codemode/invoke.js"
                ))
                .unwrap();
            assert_eq!(ctx.eval::<String, _>("typeof Date").unwrap(), "undefined");
            let request = || {
                Function::new(ctx.clone(), |_: String, _: String| -> String {
                    "null".to_string()
                })
                .unwrap()
            };
            let identity: Function = ctx.eval("x => x").unwrap();
            let out: String = invoke
                .call((identity, "[1,2,3]".to_string(), request()))
                .unwrap();
            assert_eq!(out, "[1,2,3]");

            let unsafe_number: Function = ctx.eval("x => ({n: 9007199254740992})").unwrap();
            assert!(
                invoke
                    .call::<_, String>((unsafe_number, "null".to_string(), request()))
                    .is_err()
            );

            let imported: Function = ctx.eval("(x, call) => call('alias', x)").unwrap();
            let request = Function::new(ctx.clone(), |name: String, bytes: String| -> String {
                assert_eq!(name, "alias");
                assert_eq!(bytes, "7");
                "42".to_string()
            })
            .unwrap();
            let out: String = invoke.call((imported, "7".to_string(), request)).unwrap();
            assert_eq!(out, "42");
        });
    }
}
