//! Live Linux Wayland headless E2E test for `alan-comp --backend headless` (ADR-0076).
//!
//! Spawns the real `alan-comp` binary with `--backend headless --privileged-shell`, connects a
//! real `wayland-client` over the freshly created `WAYLAND_DISPLAY` socket, maps a real
//! `xdg_toplevel` backed by a `wl_shm` buffer plus a `wlr-layer-shell-v1` surface, and verifies
//! bidirectional `/mnt/sys/win` `aP` parity (`status`, `meta.json`, `resize`, `focus`, `close`,
//! unmap on disconnect, and graceful `SIGTERM` shutdown).

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use alan_sysfs::{WinStatus, WindowMeta};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

type UnixApClient = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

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

#[derive(Default)]
struct ClientApp {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    xdg_surface_configured: bool,
    toplevel_sizes: Vec<(i32, i32)>,
    toplevel_activated: bool,
    toplevel_closed: bool,
    layer_configured: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientApp {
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
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for ClientApp {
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

impl Dispatch<wl_shm::WlShm, ()> for ClientApp {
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

impl Dispatch<wl_shm_pool::WlShmPool, ()> for ClientApp {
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

impl Dispatch<wl_buffer::WlBuffer, ()> for ClientApp {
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

impl Dispatch<wl_surface::WlSurface, ()> for ClientApp {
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

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientApp {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientApp {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.xdg_surface_configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ClientApp {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                if width > 0 && height > 0 {
                    state.toplevel_sizes.push((width, height));
                }
                let activated = states.as_chunks::<4>().0.iter().any(|&chunk| {
                    u32::from_ne_bytes(chunk) == xdg_toplevel::State::Activated as u32
                });
                state.toplevel_activated = activated;
            }
            xdg_toplevel::Event::Close => {
                state.toplevel_closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for ClientApp {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for ClientApp {
    fn event(
        state: &mut Self,
        layer_surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer_surface.ack_configure(serial);
            state.layer_configured = true;
        }
    }
}

async fn connect_domain(path: &Path) -> UnixApClient {
    let stream = must(UnixStream::connect(path).await, "connect sysfs domain");
    let (read_half, write_half) = stream.into_split();
    ImportedFileServer::new(BufReader::new(read_half), write_half)
}

async fn ap_read_all(client: &UnixApClient, parts: &[&str]) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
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

async fn ap_write_ctl(
    client: &UnixApClient,
    parts: &[&str],
    payload: &str,
) -> Result<(), ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Write).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    if let Err(err) = client.write(fid, 0, payload.as_bytes()).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    client.clunk(fid).await
}

async fn wait_for_path(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

fn pump_wayland_until(
    queue: &mut wayland_client::EventQueue<ClientApp>,
    app: &mut ClientApp,
    timeout: Duration,
    predicate: impl Fn(&ClientApp) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let _ = queue.roundtrip(app);
        if predicate(app) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    predicate(app)
}

#[tokio::test]
async fn live_headless_wayland_toplevel_layer_shell_and_sysfs_win_parity() {
    let temp = must(tempfile::tempdir(), "create tempdir");
    let runtime_dir = temp.path().join("run");
    let sock_dir = temp.path().join("sys");
    must(
        std::fs::create_dir_all(&runtime_dir),
        "create XDG_RUNTIME_DIR",
    );
    let wayland_name = format!("wayland-alan-e2e-{}", std::process::id());
    let wayland_path = runtime_dir.join(&wayland_name);
    let win_sock = sock_dir.join("sys-win.sock");

    let bin = env!("CARGO_BIN_EXE_alan-comp");
    let child = must(
        Command::new(bin)
            .args([
                "--backend",
                "headless",
                "--privileged-shell",
                "--socket-dir",
                &sock_dir.to_string_lossy(),
                "--wayland-socket",
                &wayland_name,
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn(),
        "spawn alan-comp --backend headless",
    );
    let mut guard = ChildGuard(child);

    wait_for_path(&wayland_path, Duration::from_secs(10)).await;
    wait_for_path(&win_sock, Duration::from_secs(10)).await;

    let stream = must(
        StdUnixStream::connect(&wayland_path),
        "connect raw Wayland socket",
    );
    let conn = must(Connection::from_socket(stream), "create wayland Connection");
    let mut queue = conn.new_event_queue::<ClientApp>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    let mut app = ClientApp::default();
    must(queue.roundtrip(&mut app), "initial registry roundtrip");

    let compositor = app
        .compositor
        .clone()
        .unwrap_or_else(|| panic!("wl_compositor global missing"));
    let shm = app
        .shm
        .clone()
        .unwrap_or_else(|| panic!("wl_shm global missing"));
    let wm_base = app
        .wm_base
        .clone()
        .unwrap_or_else(|| panic!("xdg_wm_base global missing"));
    let layer_shell = app
        .layer_shell
        .clone()
        .unwrap_or_else(|| panic!("zwlr_layer_shell_v1 global missing"));

    // 1. Verify wlr-layer-shell-v1 surface creation & configure.
    let layer_wl_surface = compositor.create_surface(&qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &layer_wl_surface,
        None,
        zwlr_layer_shell_v1::Layer::Top,
        "alan-panel".to_string(),
        &qh,
        (),
    );
    layer_surface.set_size(1920, 32);
    layer_wl_surface.commit();
    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.layer_configured
        }),
        "expected zwlr_layer_surface_v1 configure"
    );

    // 2. Create real xdg_toplevel: initial bufferless commit -> wait for xdg_surface configure ->
    // attach wl_shm buffer and commit (per xdg_shell protocol).
    let wl_surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&wl_surface, &qh, ());
    let xdg_toplevel = xdg_surface.get_toplevel(&qh, ());
    xdg_toplevel.set_app_id("org.alan.test".to_string());
    xdg_toplevel.set_title("Live Wayland Window".to_string());
    wl_surface.commit();

    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.xdg_surface_configured
        }),
        "expected initial xdg_surface configure before attaching buffer"
    );

    // Bufferless initial commit must NOT map into /mnt/sys/win yet.
    let win_client = connect_domain(&win_sock).await;
    let pre_map_bytes = must(
        ap_read_all(&win_client, &["status"]).await,
        "read pre-map win status",
    );
    let pre_map_status: WinStatus = must(
        serde_json::from_slice(&pre_map_bytes),
        "parse pre-map WinStatus",
    );
    assert_eq!(
        pre_map_status.window_count, 0,
        "bufferless initial commit must not register window in /mnt/sys/win"
    );

    let mut shm_file = must(tempfile::tempfile(), "create wl_shm backing file");
    let width: i32 = 64;
    let height: i32 = 64;
    let stride = width * 4;
    let size = (stride * height) as usize;
    must(
        shm_file.write_all(&vec![0xffu8; size]),
        "fill wl_shm buffer",
    );
    must(shm_file.flush(), "flush wl_shm buffer");

    let pool = shm.create_pool(shm_file.as_fd(), size as i32, &qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &qh, ());
    wl_surface.attach(Some(&buffer), 0, 0);
    wl_surface.commit();

    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            !a.toplevel_sizes.is_empty()
        }),
        "expected xdg_toplevel configure with layout dimensions"
    );
    let initial_size = *app
        .toplevel_sizes
        .last()
        .unwrap_or_else(|| panic!("missing initial configured size"));

    // 3. Verify /mnt/sys/win status and meta.json over live Unix-socket aP.
    let status_bytes = must(
        ap_read_all(&win_client, &["status"]).await,
        "read win status",
    );
    let status: WinStatus = must(serde_json::from_slice(&status_bytes), "parse WinStatus");
    assert_eq!(status.compositor, "alan-comp");
    assert_eq!(status.window_count, 1);
    let window_id = status
        .focused_id
        .clone()
        .unwrap_or_else(|| panic!("expected focused window id"));

    let meta_bytes = must(
        ap_read_all(&win_client, &["windows", &window_id, "meta.json"]).await,
        "read window meta.json",
    );
    let meta: WindowMeta = must(serde_json::from_slice(&meta_bytes), "parse WindowMeta");
    assert_eq!(meta.app_id, "org.alan.test");
    assert_eq!(meta.title, "Live Wayland Window");
    assert_eq!(initial_size.0 as u32, meta.rect.width);
    assert_eq!(initial_size.1 as u32, meta.rect.height);

    // 4. Resize via /mnt/sys/win/windows/<id>/ctl -> live xdg_toplevel::Configure with updated width.
    must(
        ap_write_ctl(&win_client, &["windows", &window_id, "ctl"], "resize 0.75").await,
        "write resize ctl",
    );
    let resized_meta_bytes = must(
        ap_read_all(&win_client, &["windows", &window_id, "meta.json"]).await,
        "read resized window meta.json",
    );
    let resized_meta: WindowMeta = must(
        serde_json::from_slice(&resized_meta_bytes),
        "parse resized WindowMeta",
    );
    assert!(
        resized_meta.rect.width > meta.rect.width,
        "expected resized width {} > {}",
        resized_meta.rect.width,
        meta.rect.width
    );
    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.toplevel_sizes.iter().any(|&(w, h)| {
                w as u32 == resized_meta.rect.width && h as u32 == resized_meta.rect.height
            })
        }),
        "expected xdg_toplevel::Configure matching resized rect {:?}",
        resized_meta.rect
    );

    // 5. Focus via /mnt/sys/win/ctl -> Activated state preserved.
    must(
        ap_write_ctl(&win_client, &["ctl"], &format!("focus {window_id}")).await,
        "write focus ctl",
    );
    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.toplevel_activated
        }),
        "expected Activated state after focus ctl"
    );

    // 6. Close via /mnt/sys/win/ctl -> live xdg_toplevel::Close delivered.
    must(
        ap_write_ctl(&win_client, &["ctl"], &format!("close {window_id}")).await,
        "write close ctl",
    );
    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.toplevel_closed
        }),
        "expected xdg_toplevel::Close after close ctl"
    );

    // 6b. Map a second toplevel, verify focus moves to it, then null-buffer unmap it and verify
    // focus transfers cleanly back to window 1.
    app.xdg_surface_configured = false;
    let wl_surface_2 = compositor.create_surface(&qh, ());
    let xdg_surface_2 = wm_base.get_xdg_surface(&wl_surface_2, &qh, ());
    let xdg_toplevel_2 = xdg_surface_2.get_toplevel(&qh, ());
    xdg_toplevel_2.set_app_id("org.alan.test.second".to_string());
    xdg_toplevel_2.set_title("Second Wayland Window".to_string());
    wl_surface_2.commit();
    assert!(
        pump_wayland_until(&mut queue, &mut app, Duration::from_secs(5), |a| {
            a.xdg_surface_configured
        }),
        "expected initial configure for second xdg_surface"
    );
    wl_surface_2.attach(Some(&buffer), 0, 0);
    wl_surface_2.commit();
    let _ = queue.roundtrip(&mut app);

    let two_win_deadline = Instant::now() + Duration::from_secs(5);
    let mut second_focused = false;
    while Instant::now() < two_win_deadline {
        let _ = queue.roundtrip(&mut app);
        let bytes = must(
            ap_read_all(&win_client, &["status"]).await,
            "poll win status for 2 windows",
        );
        let st: WinStatus = must(serde_json::from_slice(&bytes), "parse 2-window WinStatus");
        if st.window_count == 2 && st.focused_id.as_deref() != Some(window_id.as_str()) {
            second_focused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        second_focused,
        "expected second mapped window to take focus"
    );

    // Null-buffer commit on window 2 must unmap it and transfer focus back to window 1.
    app.toplevel_activated = false;
    wl_surface_2.attach(None, 0, 0);
    wl_surface_2.commit();
    let _ = queue.roundtrip(&mut app);

    let focus_back_deadline = Instant::now() + Duration::from_secs(5);
    let mut focus_restored = false;
    while Instant::now() < focus_back_deadline {
        let _ = queue.roundtrip(&mut app);
        let bytes = must(
            ap_read_all(&win_client, &["status"]).await,
            "poll win status after null-buffer unmap",
        );
        let st: WinStatus = must(serde_json::from_slice(&bytes), "parse WinStatus");
        if st.window_count == 1
            && st.focused_id.as_deref() == Some(window_id.as_str())
            && app.toplevel_activated
        {
            focus_restored = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        focus_restored,
        "expected null-buffer unmap to remove window 2 and transfer Activated focus back to window 1"
    );

    // 7. Destroying toplevels & disconnecting client unmaps remaining window to window_count == 0.
    xdg_toplevel_2.destroy();
    xdg_surface_2.destroy();
    wl_surface_2.destroy();
    xdg_toplevel.destroy();
    xdg_surface.destroy();
    wl_surface.destroy();
    layer_surface.destroy();
    layer_wl_surface.destroy();
    buffer.destroy();
    pool.destroy();
    let _ = queue.roundtrip(&mut app);
    drop(queue);
    drop(conn);

    let unmap_deadline = Instant::now() + Duration::from_secs(5);
    let mut unmapped = false;
    while Instant::now() < unmap_deadline {
        let bytes = must(
            ap_read_all(&win_client, &["status"]).await,
            "poll win status",
        );
        let st: WinStatus = must(serde_json::from_slice(&bytes), "parse WinStatus");
        if st.window_count == 0 {
            unmapped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        unmapped,
        "expected window_count == 0 after client disconnect"
    );

    // 8. Graceful SIGTERM shutdown.
    let pid = guard.0.id();
    let kill_status = must(
        Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status(),
        "send SIGTERM to alan-comp",
    );
    assert!(kill_status.success(), "kill -TERM should succeed");
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let mut exited_cleanly = false;
    while Instant::now() < wait_deadline {
        if let Some(status) = must(guard.0.try_wait(), "poll alan-comp exit") {
            assert!(
                status.success(),
                "expected clean exit status on SIGTERM, got {status:?}"
            );
            exited_cleanly = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        exited_cleanly,
        "alan-comp did not exit cleanly after SIGTERM"
    );
}
