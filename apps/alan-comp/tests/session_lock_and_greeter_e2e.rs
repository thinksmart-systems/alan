//! Live Linux E2E tests for `ext-session-lock-v1` privacy redaction / fail-closed crash
//! survival and isolated `--greeter` compositor mode (`ADR-0076`, Task `3.3`).

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use alan_sysfs::surface_bridge::{
    CompositorToShellMessage, SURFACE_BRIDGE_PROTOCOL_VERSION, SURFACE_BRIDGE_SOCKET_NAME,
    ShellToCompositorMessage, SurfaceBridgeStream,
};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type UnixApClient = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

const ENV_GREETER_REPORT: &str = "ALAN_E2E_GREETER_REPORT_FILE";
const ENV_DESKTOP_READY: &str = "ALAN_E2E_LOCK_DESKTOP_READY_FILE";
const ENV_DESKTOP_STOP: &str = "ALAN_E2E_LOCK_DESKTOP_STOP_FILE";
const TEST_GREETD_SOCK: &str = "/run/alan-e2e-greetd.sock";

fn must<T, E: std::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
    res.unwrap_or_else(|err| panic!("{ctx}: {err:?}"))
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn wait_for_socket(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for socket {}", path.display());
}

async fn connect_ap(path: &Path) -> UnixApClient {
    let stream = must(UnixStream::connect(path).await, "connect aP socket");
    let (read_half, write_half) = stream.into_split();
    ImportedFileServer::new(BufReader::new(read_half), write_half)
}

async fn ap_read_string(client: &UnixApClient, segments: &[&str]) -> Result<String, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = segments.iter().map(|s| (*s).to_string()).collect();
    let _ = client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Read).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    let bytes = client.read(fid, 0, 16 * 1024).await;
    let _ = client.clunk(fid).await;
    Ok(String::from_utf8_lossy(&bytes?).into_owned())
}

async fn handshake_shell(bridge_sock: &Path, shell_name: &str) -> SurfaceBridgeStream {
    let bridge = must(
        SurfaceBridgeStream::connect(bridge_sock).await,
        "connect surface bridge",
    );
    must(
        bridge
            .send_shell_message(&ShellToCompositorMessage::Hello {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                shell_name: shell_name.to_string(),
            })
            .await,
        "send Shell Hello",
    );
    let (ack, fds) = must(
        must(
            tokio::time::timeout(Duration::from_secs(5), bridge.recv_compositor_message()).await,
            "timeout waiting for HelloAck",
        ),
        "recv HelloAck",
    );
    assert!(fds.is_empty());
    assert!(matches!(ack, CompositorToShellMessage::HelloAck { .. }));
    bridge
}

fn create_shm_buffer<D>(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<D>,
    width: u32,
    height: u32,
) -> (
    tempfile::NamedTempFile,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
)
where
    D: Dispatch<wl_shm_pool::WlShmPool, ()> + Dispatch<wl_buffer::WlBuffer, ()> + 'static,
{
    let stride = width * 4;
    let size = (stride * height) as usize;
    let mut file = must(tempfile::NamedTempFile::new(), "create shm tempfile");
    let row = vec![0x33u8; stride as usize];
    for _ in 0..height {
        must(file.write_all(&row), "write shm row");
    }
    must(file.flush(), "flush shm file");
    let pool = shm.create_pool(file.as_file().as_fd(), size as i32, qh, ());
    let buf = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        qh,
        (),
    );
    (file, pool, buf)
}

#[derive(Default)]
struct E2eDesktopClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    configured: bool,
    configured_size: Option<(i32, i32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for E2eDesktopClient {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(E2eDesktopClient: ignore wl_compositor::WlCompositor);
delegate_noop!(E2eDesktopClient: ignore wl_shm::WlShm);
delegate_noop!(E2eDesktopClient: ignore wl_shm_pool::WlShmPool);
delegate_noop!(E2eDesktopClient: ignore wl_buffer::WlBuffer);
delegate_noop!(E2eDesktopClient: ignore wl_surface::WlSurface);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for E2eDesktopClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for E2eDesktopClient {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for E2eDesktopClient {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.configured_size = Some((width, height));
        }
    }
}

#[derive(Default)]
struct E2eLockClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    locked: bool,
    finished: bool,
    kbd_entered: bool,
    surface_configure: Option<(u32, u32, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for E2eLockClient {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_output" => {
                    state.output = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(E2eLockClient: ignore wl_compositor::WlCompositor);
delegate_noop!(E2eLockClient: ignore wl_shm::WlShm);
delegate_noop!(E2eLockClient: ignore wl_shm_pool::WlShmPool);
delegate_noop!(E2eLockClient: ignore wl_buffer::WlBuffer);
delegate_noop!(E2eLockClient: ignore wl_surface::WlSurface);
delegate_noop!(E2eLockClient: ignore wl_output::WlOutput);
delegate_noop!(E2eLockClient: ignore ext_session_lock_manager_v1::ExtSessionLockManagerV1);

impl Dispatch<wl_seat::WlSeat, ()> for E2eLockClient {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
            && caps.contains(wl_seat::Capability::Keyboard)
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for E2eLockClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_keyboard::Event::Enter { .. }) {
            state.kbd_entered = true;
        }
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for E2eLockClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => state.locked = true,
            ext_session_lock_v1::Event::Finished => state.finished = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for E2eLockClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            state.surface_configure = Some((serial, width, height));
        }
    }
}

fn connect_wayland_path(path: &Path) -> Connection {
    let stream = must(StdUnixStream::connect(path), "connect wayland socket");
    must(Connection::from_socket(stream), "Connection::from_socket")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_lock_e2e_redacts_bridge_rejects_concurrent_survives_crash_and_unlocks() {
    let dir = must(tempfile::tempdir(), "create tempdir");
    let runtime_dir = dir.path().join("xdg");
    let socket_dir = dir.path().join("sys");
    must(std::fs::create_dir_all(&runtime_dir), "create xdg dir");
    let wayland_name = "wayland-alan-lock-e2e";
    let wayland_path = runtime_dir.join(wayland_name);

    let comp = ChildGuard(must(
        Command::new(env!("CARGO_BIN_EXE_alan-comp"))
            .args([
                "--backend",
                "headless",
                "--socket-dir",
                &socket_dir.display().to_string(),
                "--wayland-socket",
                wayland_name,
                "--privileged-shell",
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        "spawn alan-comp",
    ));

    let sec_sock = socket_dir.join("sys-security.sock");
    let bridge_sock = socket_dir.join(SURFACE_BRIDGE_SOCKET_NAME);
    wait_for_socket(&wayland_path, Duration::from_secs(5)).await;
    wait_for_socket(&sec_sock, Duration::from_secs(5)).await;
    wait_for_socket(&bridge_sock, Duration::from_secs(5)).await;

    // 1. Spawn a separate-PID desktop client (`org.alan.foot`) so its `SO_PEERCRED` PID differs
    //    from the Shell bridge client (preserving `is_shell_window` self-mirror exclusion).
    let desktop_ready = dir.path().join("desktop-ready.flag");
    let desktop_stop = dir.path().join("desktop-stop.flag");
    let test_exe: PathBuf = must(std::env::current_exe(), "current_exe");
    let desktop_child = ChildGuard(must(
        Command::new(&test_exe)
            .args([
                "--exact",
                "session_lock_desktop_client_helper",
                "--ignored",
                "--nocapture",
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env("WAYLAND_DISPLAY", wayland_name)
            .env(ENV_DESKTOP_READY, &desktop_ready)
            .env(ENV_DESKTOP_STOP, &desktop_stop)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        "spawn separate-PID desktop Wayland client",
    ));
    wait_for_socket(&desktop_ready, Duration::from_secs(5)).await;

    // 2. Connect Shell on sys-surface-bridge.sock -> receive initial live unredacted frame.
    let shell = handshake_shell(&bridge_sock, "alan-gui-lock-e2e").await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut initial_live = false;
    while Instant::now() < deadline {
        if let Ok(Ok((CompositorToShellMessage::FrameReady(desc), fds))) =
            tokio::time::timeout(Duration::from_millis(300), shell.recv_compositor_message()).await
            && !desc.privacy_redacted
            && fds.len() == 1
        {
            must(
                shell
                    .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                        window_id: desc.window_id,
                        seq: desc.seq,
                    })
                    .await,
                "release initial frame",
            );
            initial_live = true;
            break;
        }
    }
    assert!(
        initial_live,
        "expected initial unredacted FrameReady with 1 fd"
    );

    let sec_client = connect_ap(&sec_sock).await;
    assert_eq!(
        must(
            ap_read_string(&sec_client, &["lock_state"]).await,
            "read lock_state"
        ),
        "unlocked\n"
    );

    // 3. Lock Client #1 locks, receives 1920x1080 configure + keyboard enter, then crashes on cue.
    let crash_lock1 = Arc::new(AtomicBool::new(false));
    let crash_lock1_cl = Arc::clone(&crash_lock1);
    let lock1_ready = Arc::new(Mutex::new(Option::<(u32, u32, bool)>::None));
    let lock1_ready_cl = Arc::clone(&lock1_ready);
    let wl_lock1_path = wayland_path.clone();
    let lock1_thread = std::thread::spawn(move || {
        let conn = connect_wayland_path(&wl_lock1_path);
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = E2eLockClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "lock1 registry");
        must(queue.roundtrip(&mut app), "lock1 seat");

        let mgr = app
            .lock_manager
            .clone()
            .unwrap_or_else(|| panic!("missing ext_session_lock_manager_v1"));
        let lock = mgr.lock(&qh, ());
        must(queue.roundtrip(&mut app), "lock1 lock()");
        assert!(app.locked, "lock1 expected Locked");

        let comp = app
            .compositor
            .clone()
            .unwrap_or_else(|| panic!("missing wl_compositor"));
        let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
        let out = app
            .output
            .clone()
            .unwrap_or_else(|| panic!("missing wl_output"));
        let surf = comp.create_surface(&qh, ());
        let lock_surf = lock.get_lock_surface(&surf, &out, &qh, ());
        must(queue.roundtrip(&mut app), "lock1 get_lock_surface");
        let (serial, width, height) = app
            .surface_configure
            .unwrap_or_else(|| panic!("missing lock1 configure"));
        lock_surf.ack_configure(serial);
        let (_file, _pool, buf) = create_shm_buffer(&shm, &qh, width, height);
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        let focus_deadline = Instant::now() + Duration::from_secs(2);
        while !app.kbd_entered && Instant::now() < focus_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Ok(mut guard) = lock1_ready_cl.lock() {
            *guard = Some((width, height, app.kbd_entered));
        }

        let lock_deadline = Instant::now() + Duration::from_secs(15);
        while !crash_lock1_cl.load(Ordering::Acquire) && Instant::now() < lock_deadline {
            let _ = queue.roundtrip(&mut app);
            std::thread::sleep(Duration::from_millis(10));
        }
        // Simulate abrupt lock client crash without calling `unlock_and_destroy`.
    });

    let wait_lock1 = Instant::now() + Duration::from_secs(5);
    let mut lock1_info = None;
    while Instant::now() < wait_lock1 {
        if let Ok(guard) = lock1_ready.lock()
            && let Some(info) = *guard
        {
            lock1_info = Some(info);
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        lock1_info,
        Some((1920, 1080, true)),
        "expected lock surface configure(1920, 1080) and keyboard enter"
    );

    // /mnt/sys/security/lock_state must read "locked\n" and Shell must receive zero-FD redaction.
    assert_eq!(
        must(
            ap_read_string(&sec_client, &["lock_state"]).await,
            "read locked state"
        ),
        "locked\n"
    );
    let redact_deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_redacted = false;
    while Instant::now() < redact_deadline {
        if let Ok(Ok((CompositorToShellMessage::FrameReady(desc), fds))) =
            tokio::time::timeout(Duration::from_millis(300), shell.recv_compositor_message()).await
            && desc.privacy_redacted
        {
            assert!(fds.is_empty(), "redacted frame must carry 0 fds");
            saw_redacted = true;
            break;
        }
    }
    assert!(
        saw_redacted,
        "expected privacy_redacted FrameReady with 0 fds"
    );

    // 4. Concurrent Lock Client #2 must receive `finished`.
    let wl_lock2_path = wayland_path.clone();
    let concurrent_finished = tokio::task::spawn_blocking(move || {
        let conn = connect_wayland_path(&wl_lock2_path);
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = E2eLockClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "lock2 registry");
        let mgr = app
            .lock_manager
            .clone()
            .unwrap_or_else(|| panic!("missing ext_session_lock_manager_v1"));
        let lock = mgr.lock(&qh, ());
        must(queue.roundtrip(&mut app), "lock2 lock()");
        let finished = app.finished && !app.locked;
        lock.destroy();
        let _ = queue.roundtrip(&mut app);
        finished
    })
    .await;
    assert!(
        must(concurrent_finished, "join lock2"),
        "concurrent lock attempt must be rejected via finished"
    );

    // 5. Crash Lock Client #1 -> session MUST stay locked (fail-closed).
    crash_lock1.store(true, Ordering::Release);
    let _ = lock1_thread.join();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        must(
            ap_read_string(&sec_client, &["lock_state"]).await,
            "read fail-closed lock_state"
        ),
        "locked\n"
    );

    // 6. Recovery Lock Client #3 locks & cleanly calls `unlock_and_destroy` -> session unlocks
    //    and Shell receives a live unredacted FrameReady with 1 fd.
    let recovered = tokio::task::spawn_blocking(move || {
        let conn = connect_wayland_path(&wayland_path);
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut app = E2eLockClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        must(queue.roundtrip(&mut app), "lock3 registry");
        let mgr = app
            .lock_manager
            .clone()
            .unwrap_or_else(|| panic!("missing ext_session_lock_manager_v1"));
        let lock = mgr.lock(&qh, ());
        must(queue.roundtrip(&mut app), "lock3 lock()");
        if !app.locked {
            return false;
        }
        lock.unlock_and_destroy();
        must(queue.roundtrip(&mut app), "lock3 unlock_and_destroy");
        true
    })
    .await;
    assert!(must(recovered, "join lock3"), "recovery lock client failed");

    let unlock_deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_unlocked_state = false;
    while Instant::now() < unlock_deadline {
        if let Ok(text) = ap_read_string(&sec_client, &["lock_state"]).await
            && text == "unlocked\n"
        {
            saw_unlocked_state = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw_unlocked_state, "lock_state did not return to unlocked");

    let unredact_deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_restored_frame = false;
    while Instant::now() < unredact_deadline {
        if let Ok(Ok((CompositorToShellMessage::FrameReady(desc), fds))) =
            tokio::time::timeout(Duration::from_millis(300), shell.recv_compositor_message()).await
            && !desc.privacy_redacted
            && fds.len() == 1
        {
            saw_restored_frame = true;
            break;
        }
    }
    assert!(
        saw_restored_frame,
        "expected unredacted FrameReady with 1 fd after unlock"
    );

    let _ = std::fs::write(&desktop_stop, b"stop\n");
    drop(desktop_child);
    drop(comp);
}

#[test]
#[ignore = "invoked as separate-PID desktop client by session_lock_e2e_redacts_bridge_rejects_concurrent_survives_crash_and_unlocks"]
fn session_lock_desktop_client_helper() {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let ready_path = PathBuf::from(
        std::env::var(ENV_DESKTOP_READY)
            .unwrap_or_else(|e| panic!("missing {ENV_DESKTOP_READY}: {e}")),
    );
    let stop_path = PathBuf::from(
        std::env::var(ENV_DESKTOP_STOP)
            .unwrap_or_else(|e| panic!("missing {ENV_DESKTOP_STOP}: {e}")),
    );

    let sock_path = PathBuf::from(&runtime_dir).join(&wayland_display);
    let conn = connect_wayland_path(&sock_path);
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut app = E2eDesktopClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    must(queue.roundtrip(&mut app), "desktop helper registry");

    let comp = app
        .compositor
        .clone()
        .unwrap_or_else(|| panic!("missing wl_compositor"));
    let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
    let wm = app
        .wm_base
        .clone()
        .unwrap_or_else(|| panic!("missing xdg_wm_base"));
    let surf = comp.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let tl = xdg.get_toplevel(&qh, ());
    tl.set_app_id("org.alan.foot".to_string());
    surf.commit();
    let cfg_deadline = Instant::now() + Duration::from_secs(5);
    while !app.configured && Instant::now() < cfg_deadline {
        let _ = queue.roundtrip(&mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (_file, pool, buf) = create_shm_buffer(&shm, &qh, 64, 64);
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    must(queue.roundtrip(&mut app), "desktop helper commit");
    must(std::fs::write(&ready_path, b"ready\n"), "write ready flag");

    let life_deadline = Instant::now() + Duration::from_secs(20);
    while !stop_path.exists() && Instant::now() < life_deadline {
        let _ = queue.roundtrip(&mut app);
        std::thread::sleep(Duration::from_millis(20));
    }
    tl.destroy();
    xdg.destroy();
    surf.destroy();
    buf.destroy();
    pool.destroy();
}

#[test]
fn greeter_mode_runs_isolated_and_exits_when_greeter_child_exits() {
    let dir = must(tempfile::tempdir(), "create tempdir");
    let runtime_dir = dir.path().join("xdg");
    let forbidden_sys_dir = dir.path().join("forbidden-sys");
    let report_file = dir.path().join("greeter-report.txt");
    must(std::fs::create_dir_all(&runtime_dir), "create xdg dir");
    let wayland_name = "wayland-alan-greeter-e2e";
    let test_exe: PathBuf = must(std::env::current_exe(), "current_exe");

    let status = must(
        Command::new(env!("CARGO_BIN_EXE_alan-comp"))
            .args([
                "--greeter",
                "--backend",
                "headless",
                "--wayland-socket",
                wayland_name,
                "--",
                &test_exe.display().to_string(),
                "--exact",
                "greeter_mode_child_helper",
                "--ignored",
                "--nocapture",
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env("ALAN_SYSFS_DIR", &forbidden_sys_dir)
            .env("GREETD_SOCK", TEST_GREETD_SOCK)
            .env(ENV_GREETER_REPORT, &report_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
        "run alan-comp --greeter",
    );
    assert!(
        status.success(),
        "alan-comp --greeter must exit cleanly when greeter child exits 0, got {status}"
    );

    let report = must(std::fs::read_to_string(&report_file), "read greeter report");
    assert!(
        report.contains(&format!("wayland_display={wayland_name}")),
        "greeter child did not observe expected WAYLAND_DISPLAY: {report}"
    );
    assert!(
        report.contains(&format!("greetd_sock={TEST_GREETD_SOCK}")),
        "greeter child did not inherit GREETD_SOCK: {report}"
    );
    assert!(
        report.contains("configured=1920x1080"),
        "greeter child did not receive fullscreen 1920x1080 configure: {report}"
    );

    // Isolated greeter mode MUST NOT bind `/mnt/sys/*` or `sys-surface-bridge.sock`.
    assert!(
        !runtime_dir.join("alan").join("sys").exists(),
        "greeter mode must not create default /mnt/sys/* socket directory"
    );
    assert!(
        !forbidden_sys_dir.exists(),
        "greeter mode must ignore ALAN_SYSFS_DIR and not bind /mnt/sys/* sockets"
    );
}

#[test]
#[ignore = "invoked as --greeter child process by greeter_mode_runs_isolated_and_exits_when_greeter_child_exits"]
fn greeter_mode_child_helper() {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let greetd_sock = std::env::var("GREETD_SOCK").unwrap_or_default();
    let report_path = PathBuf::from(
        std::env::var(ENV_GREETER_REPORT)
            .unwrap_or_else(|e| panic!("missing {ENV_GREETER_REPORT}: {e}")),
    );

    let sock_path = PathBuf::from(&runtime_dir).join(&wayland_display);
    let conn = connect_wayland_path(&sock_path);
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut app = E2eDesktopClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    must(queue.roundtrip(&mut app), "greeter child registry");

    let comp = app
        .compositor
        .clone()
        .unwrap_or_else(|| panic!("missing wl_compositor"));
    let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
    let wm = app
        .wm_base
        .clone()
        .unwrap_or_else(|| panic!("missing xdg_wm_base"));
    let surf = comp.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let tl = xdg.get_toplevel(&qh, ());
    tl.set_app_id("systems.thinksmart.alan-greeter".to_string());
    surf.commit();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.configured && Instant::now() < deadline {
        let _ = queue.roundtrip(&mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (w, h) = app.configured_size.unwrap_or((0, 0));
    let (_file, pool, buf) = create_shm_buffer(&shm, &qh, 64, 64);
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    let _ = queue.roundtrip(&mut app);

    let report = format!(
        "wayland_display={wayland_display}\ngreetd_sock={greetd_sock}\nconfigured={w}x{h}\n"
    );
    must(std::fs::write(&report_path, report), "write greeter report");

    tl.destroy();
    xdg.destroy();
    surf.destroy();
    buf.destroy();
    pool.destroy();
}
