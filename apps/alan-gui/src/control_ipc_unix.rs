//! Unix domain socket listener, `app.json` atomic manifest, peer UID verification, and NDJSON framing.

use super::*;

#[cfg(unix)]
pub(crate) fn start_control_servers_for_paths(
    paths: &ControlIpcPaths,
    registry: AgentRegistry,
    tx: tokio::sync::mpsc::UnboundedSender<ControlEnvelope>,
) -> anyhow::Result<ControlServerHandle> {
    let control_listener = bind_control_listener(&paths.control_socket)?;
    let control_guard = register_socket_cleanup(&paths.control_socket)
        .context("register exit cleanup for control.sock")?;
    let viewport_listener = match bind_control_listener(&paths.viewport_socket) {
        Ok(l) => l,
        Err(err) => {
            drop(control_guard);
            return Err(err);
        }
    };
    let viewport_guard = match register_socket_cleanup(&paths.viewport_socket) {
        Ok(g) => g,
        Err(err) => {
            drop(control_guard);
            return Err(err).context("register exit cleanup for viewport.sock");
        }
    };

    let pid = std::process::id();
    let started_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let discovery = AppDiscovery {
        app_id: APP_ID.to_string(),
        protocol: nsh_ui_sdk::nsh_ui_agent::PROTOCOL_VERSION.to_string(),
        pid,
        uid: current_euid(),
        boot_id: format!("alan-gui-{pid}-{started_at}"),
        socket: paths.control_socket.clone(),
        viewport_socket: paths.viewport_socket.clone(),
        started_at,
    };
    write_app_json_atomic(&paths.app_json, &discovery)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::with_capacity(2);
    for (name, channel, listener) in [
        (
            "alan-control-ipc",
            ControlChannel::Control,
            control_listener,
        ),
        (
            "alan-viewport-ipc",
            ControlChannel::Viewport,
            viewport_listener,
        ),
    ] {
        let (tx_c, reg_c, shut_c) = (tx.clone(), registry.clone(), Arc::clone(&shutdown));
        let handle = thread::Builder::new()
            .name(name.to_string())
            .spawn(move || run_listener_loop(listener, channel, tx_c, reg_c, shut_c))
            .with_context(|| format!("spawn {name} thread"))?;
        threads.push(handle);
    }

    Ok(ControlServerHandle {
        shutdown,
        control_socket: paths.control_socket.clone(),
        viewport_socket: paths.viewport_socket.clone(),
        app_json: paths.app_json.clone(),
        owner_pid: pid,
        threads,
        _socket_guards: vec![control_guard, viewport_guard],
    })
}

/// Binds a Unix domain socket at `socket_path` with `0o600` permissions inside a `0o700`
/// owner-verified parent directory, refusing non-socket paths and live listeners while
/// removing stale unconnected sockets.
#[cfg(unix)]
pub(crate) fn bind_control_listener(socket_path: &Path) -> anyhow::Result<UnixListener> {
    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                anyhow::bail!(
                    "refusing to replace non-socket path `{}`",
                    socket_path.display()
                );
            }
            match UnixStream::connect(socket_path) {
                Ok(_active) => anyhow::bail!(
                    "socket `{}` is already owned by a live Alan.app instance",
                    socket_path.display()
                ),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    ) =>
                {
                    let _ = fs::remove_file(socket_path);
                }
                Err(err) => anyhow::bail!(
                    "socket `{}` exists and liveness probe failed: {err}",
                    socket_path.display()
                ),
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("inspect socket `{}`", socket_path.display()));
        }
    }

    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }

    let listener = UnixListener::bind(socket_path)
        .with_context(|| format!("bind Unix socket `{}`", socket_path.display()))?;
    if let Err(err) = fs::set_permissions(socket_path, Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(socket_path);
        return Err(err).with_context(|| format!("chmod 0600 `{}`", socket_path.display()));
    }
    Ok(listener)
}

#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> anyhow::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder
        .create(dir)
        .with_context(|| format!("create runtime directory `{}`", dir.display()))?;
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("inspect runtime directory `{}`", dir.display()))?;
    if !meta.file_type().is_dir() {
        anyhow::bail!("runtime path `{}` is not a directory", dir.display());
    }
    let euid = current_euid();
    if meta.uid() != euid {
        anyhow::bail!(
            "runtime directory `{}` owned by uid {} (expected {euid})",
            dir.display(),
            meta.uid()
        );
    }
    fs::set_permissions(dir, Permissions::from_mode(0o700))
        .with_context(|| format!("chmod 0700 `{}`", dir.display()))?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn write_app_json_atomic(path: &Path, doc: &AppDiscovery) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    let tmp = path.with_file_name(format!("app.json.tmp.{}", doc.pid));
    let payload = serde_json::to_vec_pretty(doc).context("serialize app.json")?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("open temp manifest `{}`", tmp.display()))?;
    file.write_all(&payload)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::set_permissions(&tmp, Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)
        .with_context(|| format!("rename `{}` -> `{}`", tmp.display(), path.display()))?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    Ok(())
}

/// Reads `app.json` and verifies same-UID ownership + live PID (`kill(pid, 0)`).
#[cfg(unix)]
pub fn read_live_app_discovery(path: &Path) -> Option<AppDiscovery> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.uid() != current_euid() {
        return None;
    }
    let doc: AppDiscovery = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (doc.uid == current_euid() && is_pid_alive(doc.pid)).then_some(doc)
}

/// Removes `app.json` only if its recorded `pid` matches `expected_pid` and owner UID matches.
#[cfg(unix)]
pub(crate) fn remove_app_json_if_owned(path: &Path, expected_pid: u32) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.file_type().is_file() || meta.uid() != current_euid() {
        return;
    }
    if let Ok(raw) = fs::read(path)
        && let Ok(doc) = serde_json::from_slice::<AppDiscovery>(&raw)
        && doc.pid == expected_pid
        && doc.uid == current_euid()
    {
        let _ = fs::remove_file(path);
    }
}

#[cfg(not(unix))]
pub(crate) fn remove_app_json_if_owned(_path: &Path, _expected_pid: u32) {}

#[cfg(unix)]
static SIGNAL_PIPE_WR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
#[cfg(unix)]
static SIGNAL_LAST_SIG: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
#[cfg(unix)]
static SIGNAL_CLEANUP_INSTALLED: OnceLock<()> = OnceLock::new();

#[cfg(unix)]
extern "C" fn handle_termination_signal(sig: libc::c_int) {
    SIGNAL_LAST_SIG.store(sig, Ordering::Relaxed);
    let fd = SIGNAL_PIPE_WR.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = sig as u8;
        // SAFETY: `libc::write` is async-signal-safe; `fd` is a non-blocking pipe write end.
        unsafe {
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

#[cfg(unix)]
fn install_signal_handler(sig: libc::c_int) {
    // SAFETY: `sigaction` structs are zero-initialized and `handle_termination_signal` is `"C"` ABI.
    unsafe {
        let mut prev: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(sig, std::ptr::null(), &mut prev) == 0
            && prev.sa_sigaction == libc::SIG_IGN
        {
            return;
        }
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_termination_signal as *const () as usize;
        sa.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(sig, &sa, std::ptr::null_mut());
    }
}

/// Installs an async-signal-safe self-pipe watcher for `SIGINT` and `SIGTERM` so `control.sock`,
/// `viewport.sock`, and `app.json` are cleanly unlinked on signal termination.
#[cfg(unix)]
pub(crate) fn register_signal_exit_cleanup() {
    SIGNAL_CLEANUP_INSTALLED.get_or_init(|| {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element stack buffer for `pipe(2)`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        for fd in fds {
            // SAFETY: `fcntl` on newly created pipe descriptors sets `FD_CLOEXEC`.
            unsafe {
                let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
        // SAFETY: Setting `O_NONBLOCK` on the write end prevents signal handler blocking.
        unsafe {
            let flags = libc::fcntl(fds[1], libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        SIGNAL_PIPE_WR.store(fds[1], Ordering::Release);
        install_signal_handler(libc::SIGINT);
        install_signal_handler(libc::SIGTERM);

        let rd_fd = fds[0];
        let _ = thread::Builder::new()
            .name("alan-ipc-signal-cleanup".to_string())
            .spawn(move || {
                let mut byte = [0u8; 1];
                loop {
                    // SAFETY: `rd_fd` is owned by this watcher thread for its lifetime.
                    let n = unsafe { libc::read(rd_fd, byte.as_mut_ptr().cast(), 1) };
                    if n > 0 {
                        break;
                    }
                    if n == 0 {
                        return;
                    }
                    if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                        return;
                    }
                }
                super::shutdown_control_servers();
                let sig = SIGNAL_LAST_SIG.load(Ordering::Relaxed);
                if sig > 0 {
                    // SAFETY: Restore `SIG_DFL` and re-raise `sig` after IPC cleanup completes.
                    unsafe {
                        let mut dfl: libc::sigaction = std::mem::zeroed();
                        dfl.sa_sigaction = libc::SIG_DFL;
                        libc::sigemptyset(&mut dfl.sa_mask);
                        let _ = libc::sigaction(sig, &dfl, std::ptr::null_mut());
                        let _ = libc::raise(sig);
                        libc::_exit(128 + sig);
                    }
                }
                std::process::exit(0);
            });
    });
}

#[cfg(unix)]
pub(crate) fn current_euid() -> u32 {
    // SAFETY: `geteuid()` has no preconditions and is thread-safe.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` only probes process existence without delivering a signal.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
fn verify_same_uid(stream: &UnixStream) -> bool {
    let expected = current_euid();
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let (mut peer_uid, mut peer_gid) = (u32::MAX, u32::MAX);
        // SAFETY: `as_raw_fd()` returns a valid open socket descriptor for `stream`.
        let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) };
        rc == 0 && peer_uid == expected
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: u32::MAX,
            gid: u32::MAX,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` is properly aligned and `len` matches its byte size.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        rc == 0 && cred.uid == expected
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = (stream, expected);
        true
    }
}

#[cfg(unix)]
struct ConnGuard(Arc<AtomicUsize>);
#[cfg(unix)]
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(unix)]
fn try_acquire_conn(counter: &Arc<AtomicUsize>) -> Option<ConnGuard> {
    let mut cur = counter.load(Ordering::SeqCst);
    loop {
        if cur >= MAX_CONCURRENT_CONNECTIONS {
            return None;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Some(ConnGuard(Arc::clone(counter))),
            Err(actual) => cur = actual,
        }
    }
}

#[cfg(unix)]
fn run_listener_loop(
    listener: UnixListener,
    channel: ControlChannel,
    tx: tokio::sync::mpsc::UnboundedSender<ControlEnvelope>,
    registry: AgentRegistry,
    shutdown: Arc<AtomicBool>,
) {
    let active = Arc::new(AtomicUsize::new(0));
    for stream_res in listener.incoming() {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match stream_res {
            Ok(stream) => {
                if shutdown.load(Ordering::SeqCst) || !verify_same_uid(&stream) {
                    continue;
                }
                let Some(guard) = try_acquire_conn(&active) else {
                    continue;
                };
                let (conn_tx, conn_reg, conn_shut) =
                    (tx.clone(), registry.clone(), Arc::clone(&shutdown));
                let _ = thread::Builder::new()
                    .name("alan-ipc-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream, channel, &conn_tx, &conn_reg, &conn_shut);
                    });
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) if shutdown.load(Ordering::SeqCst) => break,
            Err(_) => {}
        }
    }
}

#[cfg(unix)]
fn enqueue_ndjson_line(
    outbound_tx: &SyncSender<Vec<u8>>,
    conn_closed: &AtomicBool,
    shutdown_stream: &UnixStream,
    payload: &impl Serialize,
) -> bool {
    if conn_closed.load(Ordering::Acquire) {
        return false;
    }
    let Ok(mut out) = serde_json::to_vec(payload) else {
        return true;
    };
    out.push(b'\n');
    match outbound_tx.try_send(out) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
            conn_closed.store(true, Ordering::Release);
            let _ = shutdown_stream.shutdown(Shutdown::Both);
            false
        }
    }
}

#[cfg(unix)]
pub(crate) enum LineRead {
    Line(String),
    Eof,
    WouldBlock,
}

#[cfg(unix)]
pub(crate) fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    pending: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<LineRead> {
    loop {
        if pending.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("request line exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        let remaining = (max_bytes + 1).saturating_sub(pending.len());
        let mut limited = reader.take(remaining as u64);
        match limited.read_until(b'\n', pending) {
            Ok(0) => {
                if pending.is_empty() {
                    return Ok(LineRead::Eof);
                }
                if pending.len() > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("request line exceeds maximum size of {max_bytes} bytes"),
                    ));
                }
                let raw = std::mem::take(pending);
                return String::from_utf8(raw)
                    .map(LineRead::Line)
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err));
            }
            Ok(_) => {
                if pending.len() > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("request line exceeds maximum size of {max_bytes} bytes"),
                    ));
                }
                if pending.ends_with(b"\n") {
                    let raw = std::mem::take(pending);
                    return String::from_utf8(raw)
                        .map(LineRead::Line)
                        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err));
                }
                if pending.len() >= max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("request line exceeds maximum size of {max_bytes} bytes"),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(LineRead::WouldBlock);
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(unix)]
fn handle_connection(
    stream: UnixStream,
    channel: ControlChannel,
    tx: &tokio::sync::mpsc::UnboundedSender<ControlEnvelope>,
    registry: &AgentRegistry,
    shutdown: &AtomicBool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let Ok(mut write_stream) = stream.try_clone() else {
        return;
    };
    let Ok(shutdown_stream) = stream.try_clone() else {
        return;
    };
    let (out_tx, out_rx) = sync_channel::<Vec<u8>>(MAX_OUTBOUND_QUEUE);
    let conn_closed = Arc::new(AtomicBool::new(false));
    let writer_closed = Arc::clone(&conn_closed);
    let writer_shut = match shutdown_stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let writer_thread = thread::Builder::new()
        .name("alan-ipc-writer".into())
        .spawn(move || {
            let _ = write_stream.set_write_timeout(Some(Duration::from_secs(10)));
            while let Ok(frame) = out_rx.recv() {
                if writer_closed.load(Ordering::Acquire) {
                    break;
                }
                if write_stream.write_all(&frame).is_err() || write_stream.flush().is_err() {
                    writer_closed.store(true, Ordering::Release);
                    let _ = writer_shut.shutdown(Shutdown::Both);
                    break;
                }
            }
        });
    let mut reader = BufReader::new(stream);
    let mut pending_line = Vec::new();
    let mut subscriptions: HashMap<String, ObserveGuard> = HashMap::new();
    let mut next_sub_num: u64 = 1;

    while !shutdown.load(Ordering::SeqCst) && !conn_closed.load(Ordering::Acquire) {
        let line = match read_bounded_line(&mut reader, &mut pending_line, MAX_REQUEST_LINE_BYTES) {
            Ok(LineRead::Line(line)) => line,
            Ok(LineRead::Eof) => break,
            Ok(LineRead::WouldBlock) => continue,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let raw_val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                if !enqueue_ndjson_line(
                    &out_tx,
                    &conn_closed,
                    &shutdown_stream,
                    &IpcResponse::err(
                        IpcId::Null,
                        "invalid-request",
                        format!("Invalid JSON line: {err}"),
                    ),
                ) {
                    break;
                }
                continue;
            }
        };
        let req_id = raw_val
            .get("id")
            .and_then(|v| serde_json::from_value::<IpcId>(v.clone()).ok())
            .unwrap_or(IpcId::Null);
        let response = match serde_json::from_value::<IpcRequest>(raw_val) {
            Ok(req) => match req.method.as_str() {
                "observe" => match serde_json::from_value::<ObserveOptions>(req.params.clone()) {
                    Ok(opts) => {
                        let sub_id = format!("sub-{next_sub_num}");
                        next_sub_num += 1;
                        let obs_tx = out_tx.clone();
                        let obs_closed = Arc::clone(&conn_closed);
                        let Ok(obs_shut) = shutdown_stream.try_clone() else {
                            break;
                        };
                        let event_sub_id = sub_id.clone();
                        let guard = registry.observe(
                            move |change| {
                                if channel == ControlChannel::Viewport
                                    && !is_viewport_allowlisted_id(&change.id)
                                {
                                    return;
                                }
                                let _ = enqueue_ndjson_line(
                                    &obs_tx,
                                    &obs_closed,
                                    &obs_shut,
                                    &IpcEvent::change(&event_sub_id, change.clone()),
                                );
                            },
                            opts,
                        );
                        subscriptions.insert(sub_id.clone(), guard);
                        IpcResponse::ok(req.id, json!({ "subscriptionId": sub_id }))
                    }
                    Err(err) => IpcResponse::err(
                        req.id,
                        "invalid-request",
                        format!("Invalid observe params: {err}"),
                    ),
                },
                "unobserve" => {
                    match serde_json::from_value::<UnobserveParams>(req.params.clone()) {
                        Ok(params) if subscriptions.remove(&params.subscription_id).is_some() => {
                            IpcResponse::ok(req.id, json!({ "unsubscribed": true }))
                        }
                        Ok(params) => IpcResponse::err(
                            req.id,
                            "unknown-subscription",
                            format!("Unknown subscription: {}", params.subscription_id),
                        ),
                        Err(err) => IpcResponse::err(
                            req.id,
                            "invalid-request",
                            format!("Invalid unobserve params: {err}"),
                        ),
                    }
                }
                _ => {
                    let (reply_tx, reply_rx) = sync_channel(1);
                    let req_id_fallback = req.id.clone();
                    if tx
                        .send(ControlEnvelope {
                            channel,
                            request: req,
                            reply_tx,
                        })
                        .is_err()
                    {
                        IpcResponse::err(
                            req_id_fallback,
                            "unavailable",
                            "NSH engine thread is unavailable",
                        )
                    } else {
                        match reply_rx.recv_timeout(ENGINE_DISPATCH_TIMEOUT) {
                            Ok(resp) => resp,
                            Err(RecvTimeoutError::Timeout) => IpcResponse::err(
                                req_id_fallback,
                                "timeout",
                                "timed out waiting for NSH engine thread",
                            ),
                            Err(RecvTimeoutError::Disconnected) => IpcResponse::err(
                                req_id_fallback,
                                "unavailable",
                                "NSH engine thread dropped IPC request",
                            ),
                        }
                    }
                }
            },
            Err(err) => IpcResponse::err(
                req_id,
                "invalid-request",
                format!("Invalid nsh-agent/0.3 request envelope: {err}"),
            ),
        };
        if !enqueue_ndjson_line(&out_tx, &conn_closed, &shutdown_stream, &response) {
            break;
        }
    }
    drop(subscriptions);
    drop(out_tx);
    if let Ok(jh) = writer_thread {
        let _ = jh.join();
    }
}
