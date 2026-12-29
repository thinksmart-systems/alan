//! Golden User Journey J1: Real-binary terminal PTY boot/stream/exit & 7-core-tool loop.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    unsafe_code,
    reason = "real-binary PTY and integration test harness"
)]

#[path = "support/golden_e2e.rs"]
mod golden_e2e;

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use golden_e2e::{
    MOCK_MODEL, ResponsesReply, ScriptedResponsesServer, configure_mock_responses, isolated_alan,
    save_host_grant,
};
use serde_json::json;

struct PtyState {
    parser: vt100::Parser,
    raw: Vec<u8>,
    eof: bool,
}

#[derive(Clone)]
struct PtyScreen {
    shared: Arc<(Mutex<PtyState>, Condvar)>,
}

impl PtyScreen {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(PtyState {
                    parser: vt100::Parser::new(
                        NonZeroU16::new(rows).expect("nonzero rows"),
                        NonZeroU16::new(cols).expect("nonzero cols"),
                        200,
                    ),
                    raw: Vec::new(),
                    eof: false,
                }),
                Condvar::new(),
            )),
        }
    }

    fn push_bytes(&self, bytes: &[u8]) {
        let mut guard = self.shared.0.lock().expect("pty lock");
        guard.raw.extend_from_slice(bytes);
        guard.parser.process(bytes);
        self.shared.1.notify_all();
    }

    fn mark_eof(&self) {
        let mut guard = self.shared.0.lock().expect("pty lock");
        guard.eof = true;
        self.shared.1.notify_all();
    }

    fn cursor_one_based(&self) -> (u16, u16) {
        let guard = self.shared.0.lock().expect("pty lock");
        let (r, c) = guard.parser.screen().cursor_position();
        (r.saturating_add(1), c.saturating_add(1))
    }

    fn wait_for(
        &self,
        label: &str,
        timeout: Duration,
        mut pred: impl FnMut(&str) -> bool,
    ) -> Result<String> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.shared.0.lock().expect("pty lock");
        loop {
            let contents = guard.parser.screen().contents();
            if pred(&contents) {
                return Ok(contents);
            }
            if guard.eof {
                bail!("PTY reached EOF before `{label}`.\nScreen:\n{contents}");
            }
            let now = Instant::now();
            if now >= deadline {
                bail!("timed out waiting for `{label}`.\nScreen:\n{contents}");
            }
            let (next, _) = self
                .shared
                .1
                .wait_timeout(guard, deadline - now)
                .expect("condvar wait");
            guard = next;
        }
    }

    fn raw_bytes(&self) -> Vec<u8> {
        self.shared.0.lock().expect("pty lock").raw.clone()
    }
}

fn open_pty(rows: u16, cols: u16) -> Result<(OwnedFd, OwnedFd)> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `master`, `slave`, and `ws` point to valid initialized stack storage.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &ws as *const libc::winsize as *mut libc::winsize,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).context("openpty");
    }
    // SAFETY: `openpty` returned 0 and handed us newly allocated descriptors.
    Ok(unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) })
}

fn spawn_alan_in_pty(
    slave: &OwnedFd,
    master_to_close: RawFd,
    home: &Path,
    xdg_data: &Path,
    tmp: &Path,
    cwd: &Path,
    args: &[&str],
) -> Result<Child> {
    let slave_fd = slave.as_raw_fd();
    let mut cmd = isolated_alan(home, xdg_data, tmp);
    cmd.current_dir(cwd)
        .args(args)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env_remove("NO_COLOR")
        .env_remove("ALAN_NO_SETUP")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` invokes only async-signal-safe POSIX syscalls.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            for target in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                if libc::dup2(slave_fd, target) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if slave_fd > libc::STDERR_FILENO {
                libc::close(slave_fd);
            }
            if master_to_close > libc::STDERR_FILENO {
                libc::close(master_to_close);
            }
            Ok(())
        });
    }
    cmd.spawn().context("spawn compiled alan in real PTY")
}

fn spawn_pty_reader(
    master_read: OwnedFd,
    master_write: Arc<Mutex<std::fs::File>>,
    screen: PtyScreen,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = std::fs::File::from(master_read);
        let mut buf = [0u8; 4096];
        let mut tail = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    screen.mark_eof();
                    break;
                }
                Ok(n) => {
                    let chunk = &buf[..n];
                    screen.push_bytes(chunk);
                    tail.extend_from_slice(chunk);
                    if tail.windows(4).any(|w| w == b"\x1b[6n") {
                        let (row, col) = screen.cursor_one_based();
                        let reply = format!("\x1b[{row};{col}R");
                        if let Ok(mut w) = master_write.lock() {
                            let _ = w.write_all(reply.as_bytes());
                            let _ = w.flush();
                        }
                        tail.clear();
                    } else if tail.len() > 8 {
                        let drain = tail.len() - 4;
                        tail.drain(..drain);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    screen.mark_eof();
                    break;
                }
            }
        }
    })
}

fn write_master(master: &Arc<Mutex<std::fs::File>>, bytes: &[u8]) -> Result<()> {
    let mut guard = master.lock().expect("master write lock");
    guard.write_all(bytes)?;
    guard.flush()?;
    Ok(())
}

fn wait_child_exit(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("compiled alan PTY child did not exit within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn wait_exit(&mut self, timeout: Duration) -> Result<std::process::ExitStatus> {
        let child = self.0.as_mut().expect("child");
        let status = wait_child_exit(child, timeout)?;
        self.0.take();
        Ok(status)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn pty_cooked_restored(fd: RawFd) -> bool {
    // SAFETY: `libc::termios` is POD initialized by `tcgetattr`.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open PTY descriptor and `termios` points to valid memory.
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return false;
    }
    (termios.c_lflag & libc::ICANON) != 0 && (termios.c_lflag & libc::ECHO) != 0
}

#[test]
fn j1_real_binary_pty_unconfigured_boot_granted_cwd_stream_and_clean_quit() -> Result<()> {
    let tmp = tempfile::tempdir_in("/tmp").context("short tempdir")?;
    let home_unconfigured = tmp.path().join("home-unconf");
    let xdg_unconfigured = tmp.path().join("xdg-unconf");
    let home_configured = tmp.path().join("home-conf");
    let xdg_configured = tmp.path().join("xdg-conf");
    let rt = tmp.path().join("rt");
    let project = tmp.path().join("project");
    for d in [
        &home_unconfigured,
        &xdg_unconfigured,
        &home_configured,
        &xdg_configured,
        &rt,
        &project,
    ] {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(project.join("README.md"), "j1-project-seed\n")?;

    // Part A: Unconfigured bare `alan` in a real PTY surfaces login/setup honestly and exits cleanly.
    {
        let (master, slave) = open_pty(28, 100)?;
        let master_fd = master.as_raw_fd();
        let master_read = master.try_clone().context("clone master")?;
        let master_write = Arc::new(Mutex::new(std::fs::File::from(master)));
        let mut child = ChildGuard::new(spawn_alan_in_pty(
            &slave,
            master_fd,
            &home_unconfigured,
            &xdg_unconfigured,
            &rt,
            &project,
            &["--isolated", "--ephemeral", "--no-auto-mount"],
        )?);
        drop(slave);

        let screen = PtyScreen::new(28, 100);
        let reader = spawn_pty_reader(master_read, master_write.clone(), screen.clone());

        let outcome: Result<()> = (|| {
            let booted_screen = screen.wait_for(
                "unconfigured First-Time Setup overlay",
                Duration::from_secs(15),
                |s| s.contains("First-Time Setup") && s.contains("Esc skip"),
            )?;
            assert!(
                !booted_screen.contains(MOCK_MODEL),
                "unconfigured boot must not claim a configured model:\n{booted_screen}"
            );

            // Dismiss first-run setup overlay with Esc, confirm it closed, then submit `/quit`.
            write_master(&master_write, b"\x1b")?;
            screen.wait_for("composer prompt after Esc", Duration::from_secs(6), |s| {
                !s.contains("First-Time Setup") && s.lines().any(|line| line.starts_with(": "))
            })?;
            write_master(&master_write, b"/quit")?;
            screen.wait_for(
                "/quit typed in Part A composer",
                Duration::from_secs(5),
                |s| s.contains(": /quit"),
            )?;
            write_master(&master_write, b"\r")?;
            let status = child.wait_exit(Duration::from_secs(15)).with_context(|| {
                format!(
                    "Part A screen:\n{}",
                    screen
                        .wait_for("snap", Duration::from_millis(1), |_| true)
                        .unwrap_or_default()
                )
            })?;
            assert!(
                status.success(),
                "unconfigured alan PTY did not exit cleanly: {status:?}"
            );
            assert!(
                pty_cooked_restored(master_fd),
                "TTY cooked mode (ICANON|ECHO) was not restored on unconfigured exit"
            );
            Ok(())
        })();

        drop(child);
        drop(master_write);
        let _ = reader.join();
        outcome?;
        let raw_text = String::from_utf8_lossy(&screen.raw_bytes()).into_owned();
        assert!(
            raw_text.contains("\x1b[?2004l"),
            "missing bracketed paste disable sequence on unconfigured /quit exit"
        );
    }

    // Part B: Configured real `alan` PTY with granted cwd mount, tool read of cwd, streaming mock reply, and `/quit`.
    let server = ScriptedResponsesServer::start(|_step, _req, raw| {
        if raw.contains("j1_pty_read_readme") {
            ResponsesReply::TextChunks(vec![
                "STREAM_CHUNK_ONE_".to_string(),
                "STREAM_CHUNK_TWO_OK".to_string(),
            ])
        } else {
            ResponsesReply::ToolCalls(vec![(
                "j1_pty_read_readme".into(),
                "read_file".into(),
                json!({ "path": "README.md" }),
            )])
        }
    });
    configure_mock_responses(&home_configured, &xdg_configured, &rt, server.addr);
    save_host_grant(
        &home_configured,
        &xdg_configured,
        &rt,
        "j1proj",
        &project,
        "read-write",
    );

    {
        let (master, slave) = open_pty(28, 100)?;
        let master_fd = master.as_raw_fd();
        let master_read = master.try_clone().context("clone master")?;
        let master_write = Arc::new(Mutex::new(std::fs::File::from(master)));
        let mut child = ChildGuard::new(spawn_alan_in_pty(
            &slave,
            master_fd,
            &home_configured,
            &xdg_configured,
            &rt,
            &project,
            &["--isolated", "--ephemeral", "--grant", "j1proj"],
        )?);
        drop(slave);

        let screen = PtyScreen::new(28, 100);
        let reader = spawn_pty_reader(master_read, master_write.clone(), screen.clone());

        let outcome: Result<()> = (|| {
            screen.wait_for(
                "configured composer and model",
                Duration::from_secs(15),
                |s| s.contains(MOCK_MODEL) && s.lines().any(|line| line.starts_with(": ")),
            )?;

            write_master(&master_write, b"hello from j1 pty\r")?;
            screen.wait_for("streamed mock reply on PTY", Duration::from_secs(15), |s| {
                s.contains("STREAM_CHUNK_ONE_STREAM_CHUNK_TWO_OK")
            })?;

            // Verify the real PTY mounted cwd (`/mnt/project*` or `/mnt/grants/j1proj`) and read `README.md`.
            let recorded = server.recorded_requests();
            assert!(
                recorded
                    .iter()
                    .any(|body| body.contains("hello from j1 pty")
                        && (body.contains("/mnt/project") || body.contains("/mnt/grants/j1proj"))),
                "expected mounted cwd context in real PTY turn request: {recorded:?}"
            );
            assert!(
                recorded
                    .iter()
                    .any(|body| body.contains("j1_pty_read_readme")
                        && body.contains("j1-project-seed")),
                "expected mounted cwd README.md content in real PTY tool result: {recorded:?}"
            );

            write_master(&master_write, b"/quit")?;
            screen.wait_for(
                "/quit typed in Part B composer",
                Duration::from_secs(5),
                |s| s.contains(": /quit"),
            )?;
            write_master(&master_write, b"\r")?;
            let status = child.wait_exit(Duration::from_secs(15)).with_context(|| {
                format!(
                    "Part B screen:\n{}",
                    screen
                        .wait_for("snap", Duration::from_millis(1), |_| true)
                        .unwrap_or_default()
                )
            })?;
            assert!(
                status.success(),
                "configured alan PTY exit failed: {status:?}"
            );
            assert!(
                pty_cooked_restored(master_fd),
                "TTY cooked mode (ICANON|ECHO) was not restored on configured /quit"
            );
            Ok(())
        })();

        drop(child);
        drop(master_write);
        let _ = reader.join();
        outcome?;
        let raw_text = String::from_utf8_lossy(&screen.raw_bytes()).into_owned();
        assert!(
            raw_text.contains("\x1b[?2004l"),
            "missing bracketed paste disable sequence on configured /quit exit"
        );
    }

    Ok(())
}

#[test]
fn j1_real_binary_seven_core_tools_end_to_end() {
    let tmp = tempfile::tempdir_in("/tmp").expect("tempdir");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    let rt = tmp.path().join("rt");
    let repo = tmp.path().join("repo");
    for d in [&home, &xdg, &rt, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(repo.join("seed.txt"), "initial-seed-line\n").unwrap();

    let server = ScriptedResponsesServer::start(|step, _req, _raw| match step {
        0 => ResponsesReply::ToolCalls(vec![(
            "call_1_list".into(),
            "list_dir".into(),
            json!({ "path": "." }),
        )]),
        1 => ResponsesReply::ToolCalls(vec![(
            "call_2_read".into(),
            "read_file".into(),
            json!({ "path": "seed.txt" }),
        )]),
        2 => ResponsesReply::ToolCalls(vec![(
            "call_3_write".into(),
            "write_file".into(),
            json!({ "path": "notes/created.txt", "content": "alpha-draft\nline-two\n" }),
        )]),
        3 => ResponsesReply::ToolCalls(vec![(
            "call_4_edit".into(),
            "edit_file".into(),
            json!({
                "path": "notes/created.txt",
                "old_string": "alpha-draft",
                "new_string": "omega-verified"
            }),
        )]),
        4 => ResponsesReply::ToolCalls(vec![(
            "call_5_glob".into(),
            "glob".into(),
            json!({ "pattern": "**/*.txt" }),
        )]),
        5 => ResponsesReply::ToolCalls(vec![(
            "call_6_grep".into(),
            "grep".into(),
            json!({ "pattern": "omega-verified" }),
        )]),
        6 => ResponsesReply::ToolCalls(vec![(
            "call_7_bash".into(),
            "bash".into(),
            json!({ "command": "cat notes/created.txt && pwd" }),
        )]),
        _ => ResponsesReply::text("ALL_SEVEN_TOOLS_OK"),
    });

    configure_mock_responses(&home, &xdg, &rt, server.addr);
    save_host_grant(&home, &xdg, &rt, "j1tools", &repo, "read-write");

    let out = isolated_alan(&home, &xdg, &rt)
        .current_dir(&repo)
        .args([
            "--isolated",
            "--grant",
            "j1tools",
            "--ephemeral",
            "--json",
            "-p",
            "exercise all 7 core tools",
        ])
        .output()
        .expect("run alan 7-core-tool oneshot");
    assert!(
        out.status.success(),
        "7-core-tool run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("ALL_SEVEN_TOOLS_OK"),
        "missing final assistant text in stdout:\n{stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("notes/created.txt")).unwrap(),
        "omega-verified\nline-two\n"
    );

    let recorded = server.recorded_requests();
    let main_reqs: Vec<&String> = recorded
        .iter()
        .filter(|body| !body.contains("TURN-END MEMORY WRITE PLAN"))
        .collect();
    assert_eq!(
        main_reqs.len(),
        8,
        "expected 1 initial + 7 tool-result LLM requests, got {}",
        main_reqs.len()
    );
    let final_req = main_reqs.last().unwrap();
    for expected in [
        "seed.txt",
        "initial-seed-line",
        "notes/created.txt",
        "omega-verified",
        "/mnt/grants/j1tools",
    ] {
        assert!(
            final_req.contains(expected),
            "expected `{expected}` in accumulated 7-tool transcript: {final_req}"
        );
    }
}
