//! Live Linux Texture-in-Tile & Shell-Restart Survival E2E test (`ADR-0076`, Tasks `3.1` & `3.2`).
//!
//! Spawns the real `alan-comp --backend headless --privileged-shell`, connects a separate-PID
//! `wayland-client` (`app_id = "org.alan.foot"`) committing real `wl_shm` sentinel pixels
//! (`0xFF112233`) alongside a Shell-identity window (`app_id = "systems.thinksmart.alan"`), and
//! proves over live `sys-surface-bridge.sock` (`SCM_RIGHTS`) + `/mnt/sys/win`:
//! 1. `Hello` / `HelloAck` handshake, self-mirror exclusion of `systems.thinksmart.alan`, live
//!    `FrameReady(Shm)` + `OwnedFd` pixel fidelity (`0xFF112233`), and `ReleaseFrame`.
//! 2. `SetTileGeometry(900, 700)` -> real `xdg_toplevel::Configure(900, 700)`.
//! 3. `RouteInput` (`KeyboardFocus`, `PointerMotion`, `PointerButton`, `Key`) -> real client
//!    `wl_keyboard` & `wl_pointer` events.
//! 4. **Shell Restart Survival**: dropping Shell #1 keeps the Wayland client alive and restores
//!    fallback layout, and connecting Shell #2 immediately snapshots the surviving window's
//!    `FrameReady` + `OwnedFd` with exact pixel bytes `0xFF112233`.

#![cfg(target_os = "linux")]

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use alan_sysfs::surface_bridge::{
    CompositorToShellMessage, RoutedInputEvent, SURFACE_BRIDGE_PROTOCOL_VERSION,
    SURFACE_BRIDGE_SOCKET_NAME, ShellToCompositorMessage, SurfaceBridgeStream, SurfaceBufferKind,
    SurfacePixelFormat,
};
use alan_sysfs::{WinStatus, WindowMeta};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type UnixApClient = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

const SENTINEL_PIXEL: [u8; 4] = 0xFF11_2233_u32.to_le_bytes();
const SUBSURFACE_PIXEL: [u8; 4] = 0xFF44_5566_u32.to_le_bytes();
const BUF_W: u32 = 64;
const BUF_H: u32 = 64;
const BUF_STRIDE: u32 = BUF_W * 4;
const BUF_SIZE: u32 = BUF_STRIDE * BUF_H;
const SUB_X: i32 = 8;
const SUB_Y: i32 = 8;
const SUB_W: u32 = 16;
const SUB_H: u32 = 16;
const SUB_STRIDE: u32 = SUB_W * 4;
const SUB_SIZE: u32 = SUB_STRIDE * SUB_H;

const ENV_CLIENT_ROLE: &str = "ALAN_E2E_TEXTURE_CLIENT_ROLE";
const ENV_EVENTS_FILE: &str = "ALAN_E2E_TEXTURE_EVENTS_FILE";
const ENV_STOP_FILE: &str = "ALAN_E2E_TEXTURE_STOP_FILE";
const ENV_SUBSURFACE_FILE: &str = "ALAN_E2E_TEXTURE_SUBSURFACE_FILE";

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

fn append_event(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

#[derive(Default)]
struct ExternalClientState {
    events_path: std::path::PathBuf,
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    foot_configured: bool,
    shell_configured: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ExternalClientState {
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
                "wl_subcompositor" => {
                    state.subcompositor = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_subcompositor::WlSubcompositor,
        _: wl_subcompositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_subsurface::WlSubsurface, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        _: &wl_subsurface::WlSubsurface,
        _: wl_subsurface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ExternalClientState {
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
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for ExternalClientState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                append_event(
                    &state.events_path,
                    &format!("ptr_enter:{surface_x:.1},{surface_y:.1}"),
                );
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                append_event(
                    &state.events_path,
                    &format!("ptr_motion:{surface_x:.1},{surface_y:.1}"),
                );
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                let pressed = usize::from(matches!(
                    btn_state,
                    WEnum::Value(wl_pointer::ButtonState::Pressed)
                ));
                append_event(
                    &state.events_path,
                    &format!("ptr_button:{button},{pressed}"),
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for ExternalClientState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { .. } => {
                append_event(&state.events_path, "kbd_enter");
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let pressed = usize::from(matches!(
                    key_state,
                    WEnum::Value(wl_keyboard::KeyState::Pressed)
                ));
                append_event(&state.events_path, &format!("kbd_key:{key},{pressed}"));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ExternalClientState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, &'static str> for ExternalClientState {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        tag: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if *tag == "foot" {
                state.foot_configured = true;
            } else {
                state.shell_configured = true;
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, &'static str> for ExternalClientState {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        tag: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *tag == "foot"
            && let xdg_toplevel::Event::Configure { width, height, .. } = event
            && width > 0
            && height > 0
        {
            append_event(&state.events_path, &format!("configure:{width}x{height}"));
        }
    }
}

/// Separate-PID Wayland client helper invoked by [`texture_in_tile_frame_export_input_routing_and_shell_restart_survival`].
#[test]
#[ignore = "invoked as a separate-PID child helper by texture_in_tile_e2e"]
fn external_wayland_client_helper() {
    if std::env::var_os(ENV_CLIENT_ROLE).is_none() {
        return;
    }
    let runtime_dir = must(std::env::var("XDG_RUNTIME_DIR"), "XDG_RUNTIME_DIR");
    let wayland_display = must(std::env::var("WAYLAND_DISPLAY"), "WAYLAND_DISPLAY");
    let events_path =
        std::path::PathBuf::from(must(std::env::var(ENV_EVENTS_FILE), ENV_EVENTS_FILE));
    let stop_path = std::path::PathBuf::from(must(std::env::var(ENV_STOP_FILE), ENV_STOP_FILE));
    let subsurface_path = std::path::PathBuf::from(must(
        std::env::var(ENV_SUBSURFACE_FILE),
        ENV_SUBSURFACE_FILE,
    ));

    let sock_path = Path::new(&runtime_dir).join(&wayland_display);
    let stream = must(StdUnixStream::connect(&sock_path), "connect wayland socket");
    let conn = must(Connection::from_socket(stream), "create wayland connection");
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut app = ExternalClientState {
        events_path,
        ..Default::default()
    };
    let _registry = conn.display().get_registry(&qh, ());
    must(queue.roundtrip(&mut app), "registry roundtrip");
    must(queue.roundtrip(&mut app), "seat capabilities roundtrip");

    let compositor = app
        .compositor
        .clone()
        .unwrap_or_else(|| panic!("missing wl_compositor"));
    let subcompositor = app
        .subcompositor
        .clone()
        .unwrap_or_else(|| panic!("missing wl_subcompositor"));
    let shm = app.shm.clone().unwrap_or_else(|| panic!("missing wl_shm"));
    let wm_base = app
        .wm_base
        .clone()
        .unwrap_or_else(|| panic!("missing xdg_wm_base"));

    let mut shm_file = must(tempfile::tempfile(), "create wl_shm backing file");
    let mut pixels = Vec::with_capacity(BUF_SIZE as usize);
    for _ in 0..(BUF_W * BUF_H) {
        pixels.extend_from_slice(&SENTINEL_PIXEL);
    }
    must(shm_file.write_all(&pixels), "write sentinel RGBA pixels");
    must(shm_file.flush(), "flush shm file");
    let pool = shm.create_pool(shm_file.as_fd(), BUF_SIZE as i32, &qh, ());
    let buffer = pool.create_buffer(
        0,
        BUF_W as i32,
        BUF_H as i32,
        BUF_STRIDE as i32,
        wl_shm::Format::Argb8888,
        &qh,
        (),
    );

    let mut sub_shm_file = must(tempfile::tempfile(), "create child subsurface wl_shm file");
    let mut sub_pixels = Vec::with_capacity(SUB_SIZE as usize);
    for _ in 0..(SUB_W * SUB_H) {
        sub_pixels.extend_from_slice(&SUBSURFACE_PIXEL);
    }
    must(
        sub_shm_file.write_all(&sub_pixels),
        "write child subsurface pixels",
    );
    must(sub_shm_file.flush(), "flush child subsurface shm file");
    let sub_pool = shm.create_pool(sub_shm_file.as_fd(), SUB_SIZE as i32, &qh, ());
    let sub_buffer = sub_pool.create_buffer(
        0,
        SUB_W as i32,
        SUB_H as i32,
        SUB_STRIDE as i32,
        wl_shm::Format::Argb8888,
        &qh,
        (),
    );

    // 1. External app window ("org.alan.foot") with a desync child wl_subsurface at (8, 8).
    let foot_surface = compositor.create_surface(&qh, ());
    let child_surface = compositor.create_surface(&qh, ());
    let child_subsurface = subcompositor.get_subsurface(&child_surface, &foot_surface, &qh, ());
    child_subsurface.set_position(SUB_X, SUB_Y);
    child_subsurface.set_desync();
    let foot_xdg = wm_base.get_xdg_surface(&foot_surface, &qh, "foot");
    let foot_toplevel = foot_xdg.get_toplevel(&qh, "foot");
    foot_toplevel.set_app_id("org.alan.foot".to_string());
    foot_toplevel.set_title("Alan Foot Terminal".to_string());
    foot_surface.commit();

    // 2. Shell-identity window ("systems.thinksmart.alan") verifying self-mirror exclusion.
    let shell_surface = compositor.create_surface(&qh, ());
    let shell_xdg = wm_base.get_xdg_surface(&shell_surface, &qh, "shell");
    let shell_toplevel = shell_xdg.get_toplevel(&qh, "shell");
    shell_toplevel.set_app_id("systems.thinksmart.alan".to_string());
    shell_toplevel.set_title("Alan Shell".to_string());
    shell_surface.commit();

    let cfg_deadline = Instant::now() + Duration::from_secs(5);
    while (!app.foot_configured || !app.shell_configured) && Instant::now() < cfg_deadline {
        let _ = queue.roundtrip(&mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.foot_configured && app.shell_configured);

    foot_surface.attach(Some(&buffer), 0, 0);
    foot_surface.commit();
    shell_surface.attach(Some(&buffer), 0, 0);
    shell_surface.commit();
    let _ = queue.roundtrip(&mut app);

    let mut subsurface_committed = false;
    let max_life = Instant::now() + Duration::from_secs(30);
    while !stop_path.exists() && Instant::now() < max_life {
        if !subsurface_committed && subsurface_path.exists() {
            // Commit ONLY the desync child subsurface (NOT foot_surface) to verify child-only
            // wl_subsurface commits refresh the bridged tile frame.
            child_surface.attach(Some(&sub_buffer), 0, 0);
            child_surface.commit();
            subsurface_committed = true;
        }
        let _ = queue.roundtrip(&mut app);
        std::thread::sleep(Duration::from_millis(15));
    }

    child_subsurface.destroy();
    child_surface.destroy();
    foot_toplevel.destroy();
    foot_xdg.destroy();
    foot_surface.destroy();
    shell_toplevel.destroy();
    shell_xdg.destroy();
    shell_surface.destroy();
    sub_buffer.destroy();
    sub_pool.destroy();
    buffer.destroy();
    pool.destroy();
    let _ = queue.roundtrip(&mut app);
}

async fn connect_ap_unix(path: &Path) -> std::io::Result<UnixApClient> {
    let stream = UnixStream::connect(path).await?;
    let (read_half, write_half) = stream.into_split();
    Ok(ImportedFileServer::new(
        BufReader::new(read_half),
        write_half,
    ))
}

async fn ap_read_all(client: &UnixApClient, path: &[&str]) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = path.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Read).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    let mut out = Vec::new();
    let mut offset = 0u64;
    loop {
        match client.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                offset = offset.saturating_add(chunk.len() as u64);
                out.extend_from_slice(&chunk);
            }
            Err(err) => {
                let _ = client.clunk(fid).await;
                return Err(err);
            }
        }
    }
    client.clunk(fid).await?;
    Ok(out)
}

async fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

async fn wait_for_event_substr(events_path: &Path, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(events_path)
            && text.contains(needle)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn verify_sentinel_shm_fd(fd: std::os::fd::OwnedFd, expected_size: usize, with_subsurface: bool) {
    let mut file = std::fs::File::from(fd);
    must(file.seek(SeekFrom::Start(0)), "seek memfd to 0");
    let mut bytes = Vec::new();
    must(file.read_to_end(&mut bytes), "read memfd bytes");
    assert_eq!(bytes.len(), expected_size, "memfd size mismatch");
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let x = (idx as u32) % BUF_W;
        let y = (idx as u32) / BUF_W;
        let in_sub = with_subsurface
            && (SUB_X as u32..(SUB_X as u32 + SUB_W)).contains(&x)
            && (SUB_Y as u32..(SUB_Y as u32 + SUB_H)).contains(&y);
        let expected = if in_sub {
            &SUBSURFACE_PIXEL
        } else {
            &SENTINEL_PIXEL
        };
        assert_eq!(
            chunk, expected,
            "pixel ({x},{y}) mismatch: expected {expected:?}, got {chunk:?}"
        );
    }
}

async fn handshake_shell(bridge_sock: &Path, shell_name: &str) -> SurfaceBridgeStream {
    let stream = must(
        SurfaceBridgeStream::connect(bridge_sock).await,
        "connect sys-surface-bridge.sock",
    );
    must(
        stream
            .send_shell_message(&ShellToCompositorMessage::Hello {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                shell_name: shell_name.to_string(),
            })
            .await,
        "send Shell Hello",
    );
    let inner = must(
        tokio::time::timeout(Duration::from_secs(5), stream.recv_compositor_message()).await,
        "wait HelloAck",
    );
    let (ack, fds) = must(inner, "recv HelloAck");
    assert!(fds.is_empty());
    assert_eq!(
        ack,
        CompositorToShellMessage::HelloAck {
            protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
            compositor: "alan-comp".to_string(),
        }
    );
    stream
}

#[tokio::test]
async fn texture_in_tile_frame_export_input_routing_and_shell_restart_survival() {
    let tmp = must(tempfile::tempdir(), "create tempdir");
    let runtime_dir = tmp.path().join("run");
    let socket_dir = tmp.path().join("sys");
    let events_path = tmp.path().join("client_events.log");
    let stop_path = tmp.path().join("stop");
    let subsurface_path = tmp.path().join("commit_subsurface");
    must(std::fs::create_dir_all(&runtime_dir), "mkdir runtime_dir");
    must(std::fs::create_dir_all(&socket_dir), "mkdir socket_dir");

    let comp_bin = env!("CARGO_BIN_EXE_alan-comp");
    let child = must(
        Command::new(comp_bin)
            .args([
                "--backend",
                "headless",
                "--privileged-shell",
                "--wayland-socket",
                "wayland-e2e-tile",
                "--socket-dir",
            ])
            .arg(&socket_dir)
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        "spawn alan-comp --backend headless",
    );
    let mut comp_guard = ChildGuard(child);

    let wayland_sock = runtime_dir.join("wayland-e2e-tile");
    let win_sock = socket_dir.join("sys-win.sock");
    let bridge_sock = socket_dir.join(SURFACE_BRIDGE_SOCKET_NAME);
    assert!(
        wait_for_file(&wayland_sock, Duration::from_secs(5)).await,
        "Wayland socket not created"
    );
    assert!(
        wait_for_file(&win_sock, Duration::from_secs(5)).await,
        "sys-win.sock not created"
    );
    assert!(
        wait_for_file(&bridge_sock, Duration::from_secs(5)).await,
        "sys-surface-bridge.sock not created"
    );

    let win_client = must(connect_ap_unix(&win_sock).await, "connect sys-win.sock");

    // Spawn separate-PID Wayland client mapping `org.alan.foot` + `systems.thinksmart.alan`.
    let test_exe = must(std::env::current_exe(), "current_exe");
    let client_child = must(
        Command::new(test_exe)
            .args([
                "--exact",
                "external_wayland_client_helper",
                "--ignored",
                "--nocapture",
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env("WAYLAND_DISPLAY", "wayland-e2e-tile")
            .env(ENV_CLIENT_ROLE, "1")
            .env(ENV_EVENTS_FILE, &events_path)
            .env(ENV_STOP_FILE, &stop_path)
            .env(ENV_SUBSURFACE_FILE, &subsurface_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn(),
        "spawn external_wayland_client_helper",
    );
    let mut client_guard = ChildGuard(client_child);

    // Wait for both Wayland windows to map and locate `org.alan.foot`'s window_id.
    let map_deadline = Instant::now() + Duration::from_secs(5);
    let mut foot_window_id: Option<String> = None;
    while Instant::now() < map_deadline {
        let status_bytes = must(ap_read_all(&win_client, &["status"]).await, "read status");
        let status: WinStatus = must(serde_json::from_slice(&status_bytes), "parse WinStatus");
        if status.window_count == 2 {
            for candidate in ["w-1", "w-2"] {
                if let Ok(meta_bytes) =
                    ap_read_all(&win_client, &["windows", candidate, "meta.json"]).await
                    && let Ok(meta) = serde_json::from_slice::<WindowMeta>(&meta_bytes)
                    && meta.app_id == "org.alan.foot"
                {
                    foot_window_id = Some(meta.id);
                    break;
                }
            }
            if foot_window_id.is_some() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let foot_window_id = foot_window_id.unwrap_or_else(|| panic!("org.alan.foot did not map"));

    // 1. Shell #1 connects -> receives FrameReady(Shm) + OwnedFd for org.alan.foot ONLY
    //    (systems.thinksmart.alan excluded from self-mirroring) with exact sentinel bytes.
    let shell1 = handshake_shell(&bridge_sock, "alan-gui-shell-1").await;
    let (msg1, fds1) = must(
        must(
            tokio::time::timeout(Duration::from_secs(5), shell1.recv_compositor_message()).await,
            "timeout waiting for Shell #1 FrameReady",
        ),
        "recv Shell #1 FrameReady",
    );
    let desc1 = match msg1 {
        CompositorToShellMessage::FrameReady(d) => d,
        other => panic!("expected FrameReady for Shell #1, got {other:?}"),
    };
    assert_eq!(desc1.window_id, foot_window_id);
    assert!(!desc1.privacy_redacted);
    assert_eq!(desc1.width, BUF_W);
    assert_eq!(desc1.height, BUF_H);
    assert_eq!(desc1.format, SurfacePixelFormat::Argb8888);
    assert_eq!(
        desc1.buffer,
        SurfaceBufferKind::Shm {
            stride: BUF_STRIDE,
            offset: 0,
            size: BUF_SIZE,
        }
    );
    assert_eq!(fds1.len(), 1);
    let fd1 = fds1
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("missing SHM fd"));
    verify_sentinel_shm_fd(fd1, BUF_SIZE as usize, false);

    must(
        shell1
            .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                window_id: foot_window_id.clone(),
                seq: desc1.seq,
            })
            .await,
        "send ReleaseFrame #1",
    );

    // Ensure the Shell-identity window (`systems.thinksmart.alan`) was NOT exported.
    let unexpected =
        tokio::time::timeout(Duration::from_millis(200), shell1.recv_compositor_message()).await;
    assert!(
        unexpected.is_err(),
        "expected no FrameReady for systems.thinksmart.alan, got {unexpected:?}"
    );

    // 2. SetTileGeometry -> live xdg_toplevel::Configure(900, 700).
    must(
        shell1
            .send_shell_message(&ShellToCompositorMessage::SetTileGeometry {
                window_id: foot_window_id.clone(),
                width: 900,
                height: 700,
                screen_x: 120,
                screen_y: 48,
                visible: true,
                direct_scanout_eligible: false,
            })
            .await,
        "send SetTileGeometry",
    );
    assert!(
        wait_for_event_substr(&events_path, "configure:900x700", Duration::from_secs(5)).await,
        "expected org.alan.foot to receive xdg_toplevel::Configure(900, 700)"
    );

    // 3. RouteInput (KeyboardFocus, PointerMotion, PointerButton, Key) -> live client events.
    for ev in [
        RoutedInputEvent::KeyboardFocus {
            window_id: Some(foot_window_id.clone()),
        },
        RoutedInputEvent::PointerMotion {
            window_id: foot_window_id.clone(),
            x: 42.0,
            y: 24.0,
            time_ms: 100,
        },
        RoutedInputEvent::PointerMotion {
            window_id: foot_window_id.clone(),
            x: 50.0,
            y: 30.0,
            time_ms: 101,
        },
        RoutedInputEvent::PointerButton {
            window_id: foot_window_id.clone(),
            button: 0x110,
            pressed: true,
            time_ms: 102,
        },
        RoutedInputEvent::PointerButton {
            window_id: foot_window_id.clone(),
            button: 0x110,
            pressed: false,
            time_ms: 103,
        },
        RoutedInputEvent::Key {
            window_id: foot_window_id.clone(),
            keycode: 30, // Linux evdev KEY_A
            pressed: true,
            time_ms: 104,
        },
        RoutedInputEvent::Key {
            window_id: foot_window_id.clone(),
            keycode: 30,
            pressed: false,
            time_ms: 105,
        },
    ] {
        must(
            shell1
                .send_shell_message(&ShellToCompositorMessage::RouteInput(ev))
                .await,
            "send RouteInput",
        );
    }
    for expected in [
        "kbd_enter",
        "ptr_enter:42.0,24.0",
        "ptr_motion:50.0,30.0",
        "ptr_button:272,1",
        "kbd_key:30,1",
    ] {
        assert!(
            wait_for_event_substr(&events_path, expected, Duration::from_secs(5)).await,
            "expected external Wayland client to observe '{expected}'; log:\n{}",
            std::fs::read_to_string(&events_path).unwrap_or_default()
        );
    }

    // 3b. Child-only desync wl_subsurface commit refreshes the composited tile frame with
    //     SUBSURFACE_PIXEL inside [8..24, 8..24] while preserving SENTINEL_PIXEL outside.
    must(
        std::fs::write(&subsurface_path, b"go"),
        "trigger child-only wl_subsurface commit",
    );
    let (msg_sub, fds_sub) = must(
        must(
            tokio::time::timeout(Duration::from_secs(5), shell1.recv_compositor_message()).await,
            "timeout waiting for child subsurface FrameReady",
        ),
        "recv child subsurface FrameReady",
    );
    let desc_sub = match msg_sub {
        CompositorToShellMessage::FrameReady(d) => d,
        other => panic!("expected FrameReady after child subsurface commit, got {other:?}"),
    };
    assert_eq!(desc_sub.window_id, foot_window_id);
    assert!(desc_sub.seq > desc1.seq);
    assert_eq!(desc_sub.width, BUF_W);
    assert_eq!(desc_sub.height, BUF_H);
    assert_eq!(desc_sub.format, SurfacePixelFormat::Argb8888);
    assert_eq!(fds_sub.len(), 1);
    let fd_sub = fds_sub
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("missing composited SHM fd"));
    verify_sentinel_shm_fd(fd_sub, BUF_SIZE as usize, true);
    must(
        shell1
            .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                window_id: foot_window_id.clone(),
                seq: desc_sub.seq,
            })
            .await,
        "send ReleaseFrame for child subsurface frame",
    );

    // 4. Shell Restart Survival (Task 3.2): drop Shell #1 -> client stays alive -> Shell #2
    //    connects and immediately receives surviving composited FrameReady (root + subsurface).
    drop(shell1);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let status_after_drop: WinStatus = must(
        serde_json::from_slice(&must(
            ap_read_all(&win_client, &["status"]).await,
            "read win status after Shell #1 drop",
        )),
        "parse WinStatus after Shell #1 drop",
    );
    assert_eq!(
        status_after_drop.window_count, 2,
        "external Wayland client must remain alive after Shell #1 disconnects"
    );

    let shell2 = handshake_shell(&bridge_sock, "alan-gui-shell-2").await;
    let (msg2, fds2) = must(
        must(
            tokio::time::timeout(Duration::from_secs(5), shell2.recv_compositor_message()).await,
            "timeout waiting for Shell #2 snapshot FrameReady",
        ),
        "recv Shell #2 snapshot FrameReady",
    );
    let desc2 = match msg2 {
        CompositorToShellMessage::FrameReady(d) => d,
        other => panic!("expected FrameReady snapshot for Shell #2, got {other:?}"),
    };
    assert_eq!(desc2.window_id, foot_window_id);
    assert!(!desc2.privacy_redacted);
    assert!(
        desc2.seq > desc_sub.seq,
        "expected monotonic frame seq across Shell reconnect"
    );
    assert_eq!(fds2.len(), 1);
    let fd2 = fds2
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("missing SHM fd on Shell #2 reconnect"));
    verify_sentinel_shm_fd(fd2, BUF_SIZE as usize, true);

    must(
        shell2
            .send_shell_message(&ShellToCompositorMessage::ReleaseFrame {
                window_id: foot_window_id,
                seq: desc2.seq,
            })
            .await,
        "send ReleaseFrame #2",
    );
    drop(shell2);

    // 5. Clean teardown of helper client and alan-comp.
    must(std::fs::write(&stop_path, b"stop"), "write stop marker");
    let _ = client_guard.0.wait();

    let comp_pid = comp_guard.0.id();
    let kill_status = must(
        Command::new("kill")
            .args(["-TERM", &comp_pid.to_string()])
            .status(),
        "send SIGTERM to alan-comp",
    );
    assert!(kill_status.success());
    let exit_deadline = Instant::now() + Duration::from_secs(5);
    let mut exited_cleanly = false;
    while Instant::now() < exit_deadline {
        if let Some(status) = must(comp_guard.0.try_wait(), "poll alan-comp exit") {
            assert!(status.success(), "expected clean SIGTERM exit: {status:?}");
            exited_cleanly = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(exited_cleanly, "alan-comp did not exit cleanly on SIGTERM");
    assert!(
        !bridge_sock.exists(),
        "sys-surface-bridge.sock should be removed on clean shutdown"
    );
}
