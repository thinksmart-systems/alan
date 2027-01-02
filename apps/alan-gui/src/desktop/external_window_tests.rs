//! Cross-platform tests for `Board` `Target::ExternalWindow` layout/scope/overview and
//! live `ExternalWindowClient` <-> `SurfaceBridgeListener` Unix-socket round-trips.

#![allow(clippy::expect_used, reason = "unit/integration test assertions")]

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::surface_bridge::{
    CompositorToShellMessage, PopupSurfaceState, RoutedInputEvent, SURFACE_BRIDGE_PROTOCOL_VERSION,
    ShellToCompositorMessage, SurfaceBridgeListener, SurfaceBufferKind, SurfaceFrameDescriptor,
    SurfacePixelFormat, SurfaceTransform, WindowRect,
};
use tokio::sync::watch;

use super::external_window::{ExternalWindowClient, ExternalWindowHub};
use super::layout::{Board, Target};
use super::scope::{HostScope, MachineScope};

fn short_tmp_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("alan-gui-ext-")
        .tempdir_in("/tmp")
        .unwrap_or_else(|err| panic!("create temp dir in /tmp: {err}"))
}

#[test]
fn board_external_window_tiles_pair_resize_fill_and_overview_with_agents() {
    let mut board = Board::default();
    board.viewport = 1600.;

    let agent = board.open(Target::Agent("boot-1".into(), "/agent/1".into()), false);
    let ext1 = board.open_from(Some(agent), Target::ExternalWindow("w-1".into()), false);
    let ext2 = board.open_from(Some(ext1), Target::ExternalWindow("w-2".into()), false);

    assert_eq!(board.tiles.len(), 3);
    assert_eq!(board.active, Some(ext2));
    assert!(board.width(board.tile(ext1).expect("ext1")) >= 640.);

    // Re-opening an existing external window selects it without duplicating the tile.
    assert_eq!(
        board.open(Target::ExternalWindow("w-1".into()), false),
        ext1
    );
    assert_eq!(board.tiles.len(), 3);

    // Drag resize + fill toggle + Overview behave identically to built-in tiles.
    let before = board.width(board.tile(ext1).expect("ext1"));
    board.resize(ext1, 120.);
    assert_eq!(board.width(board.tile(ext1).expect("ext1")), before + 120.);

    let _ = board.toggle_fill(ext1, 0., |_| true);
    assert!(board.tile(ext1).expect("ext1").restore_left.is_some());
    assert_eq!(
        board.width(board.tile(ext1).expect("ext1")),
        board.viewport - 2. * board.gap()
    );

    board.overview = true;
    assert_eq!(board.dock_viewport(0., 600.), None);
    board.select(ext1);
    assert!(!board.overview);
    assert_eq!(board.active, Some(ext1));

    // Dismissing an external window restores focus to a surviving tile cleanly.
    board.dismiss(ext1, true);
    assert_eq!(board.tiles.len(), 2);
    assert!(board.tile(ext1).is_none());
    assert!(board.active.is_some());
}

#[test]
fn external_window_scope_matches_all_and_local_native_only() {
    let target = Target::ExternalWindow("w-1".into());
    let snap = super::scope::ScopeSnapshot::default();
    assert!(super::scope::tile_matches_scope_pure(
        &snap,
        &target,
        &MachineScope::All
    ));
    assert!(super::scope::tile_matches_scope_pure(
        &snap,
        &target,
        &MachineScope::Host(HostScope::LocalNative)
    ));
    assert!(!super::scope::tile_matches_scope_pure(
        &snap,
        &target,
        &MachineScope::Host(HostScope::LocalVm)
    ));
}

#[tokio::test]
async fn external_window_client_round_trip_frames_input_and_reconnects_after_compositor_restart() {
    let dir = short_tmp_dir();
    let sock_dir = dir.path().join("sys");
    let listener1 = SurfaceBridgeListener::bind(&sock_dir).expect("bind listener 1");
    let sock_path = listener1.socket_path().to_path_buf();

    let hub = Arc::new(ExternalWindowHub::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let client_task = tokio::spawn(ExternalWindowClient::run_reconnect_loop(
        sock_path.clone(),
        Arc::clone(&hub),
        shutdown_rx,
    ));

    // 1. Accept first connection and perform Hello / HelloAck handshake.
    let (server1, _peer) = tokio::time::timeout(Duration::from_secs(3), listener1.accept())
        .await
        .expect("accept timeout")
        .expect("accept 1");
    let hello = server1.recv_shell_message().await.expect("recv hello 1");
    assert_eq!(
        hello,
        ShellToCompositorMessage::Hello {
            protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
            shell_name: "alan-gui".to_string(),
        }
    );
    server1
        .send_compositor_message(
            &CompositorToShellMessage::HelloAck {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                compositor: "alan-comp".to_string(),
            },
            &[],
        )
        .await
        .expect("send hello_ack 1");

    // 2. Send a real SHM FrameReady with sentinel RGBA pixels.
    let sentinel: [u8; 16] = [
        0x33, 0x22, 0x11, 0xff, 0x66, 0x55, 0x44, 0xff, 0x99, 0x88, 0x77, 0xff, 0xcc, 0xbb, 0xaa,
        0xff,
    ];
    let mut backing = tempfile::tempfile().expect("create shm backing");
    backing.write_all(&sentinel).expect("write pixels");
    backing.flush().expect("flush pixels");

    let mut sync_rx = hub.subscribe_sync();
    server1
        .send_compositor_message(
            &CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
                window_id: "w-1".to_string(),
                seq: 1,
                width: 2,
                height: 2,
                scale: 1.0,
                format: SurfacePixelFormat::Argb8888,
                buffer: SurfaceBufferKind::Shm {
                    stride: 8,
                    offset: 0,
                    size: 16,
                },
                content_rect: Some(WindowRect {
                    x: 1,
                    y: 0,
                    width: 1,
                    height: 2,
                }),
                transform: SurfaceTransform::Normal,
                privacy_redacted: false,
            }),
            &[backing.as_fd()],
        )
        .await
        .expect("send shm frame");

    // Wait until hub records the frame.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.window_entry("w-1").is_none() || hub.frame_version("w-1") == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for w-1 frame"
        );
        let _ = tokio::time::timeout(Duration::from_millis(100), sync_rx.changed()).await;
    }
    assert!(hub.is_connected());
    let entry = hub.window_entry("w-1").expect("w-1 entry");
    assert_eq!(
        (entry.width, entry.height),
        (1, 2),
        "ExternalWindowEntry dimensions should track content_rect when provided"
    );

    // Consume pending frame and verify exact pixel bytes transferred across SCM_RIGHTS.
    let frame = hub
        .take_pending_frame("w-1")
        .expect("pending frame for w-1");
    assert_eq!(frame.descriptor.seq, 1);
    assert_eq!(frame.fds.len(), 1);
    let mut rx_file = std::fs::File::from(frame.fds.into_iter().next().expect("1 fd"));
    rx_file.seek(SeekFrom::Start(0)).expect("seek 0");
    let mut got = Vec::new();
    rx_file.read_to_end(&mut got).expect("read pixels");
    assert_eq!(got, sentinel);

    // 3. Dispatch ReleaseFrame, SetTileGeometry, and RouteInput back to compositor.
    assert!(hub.send_release_frame("w-1", 1));
    assert!(hub.send_tile_geometry(
        "w-1",
        WindowRect {
            x: 120,
            y: 48,
            width: 900,
            height: 700,
        },
        true,
        true,
    ));
    assert!(hub.send_input(RoutedInputEvent::PointerMotion {
        window_id: "w-1".to_string(),
        x: 42.5,
        y: 18.0,
        time_ms: 500,
    }));

    assert_eq!(
        server1.recv_shell_message().await.expect("recv release"),
        ShellToCompositorMessage::ReleaseFrame {
            window_id: "w-1".to_string(),
            seq: 1,
        }
    );
    assert_eq!(
        server1.recv_shell_message().await.expect("recv geom"),
        ShellToCompositorMessage::SetTileGeometry {
            window_id: "w-1".to_string(),
            width: 900,
            height: 700,
            screen_x: 120,
            screen_y: 48,
            visible: true,
            direct_scanout_eligible: true,
        }
    );
    assert_eq!(
        server1.recv_shell_message().await.expect("recv input"),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::PointerMotion {
            window_id: "w-1".to_string(),
            x: 42.5,
            y: 18.0,
            time_ms: 500,
        })
    );

    // 4. Privacy-redacted frame arrives with 0 fds and updates entry.
    server1
        .send_compositor_message(
            &CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
                window_id: "w-1".to_string(),
                seq: 2,
                width: 2,
                height: 2,
                scale: 1.0,
                format: SurfacePixelFormat::Argb8888,
                buffer: SurfaceBufferKind::Shm {
                    stride: 8,
                    offset: 0,
                    size: 16,
                },
                content_rect: None,
                transform: SurfaceTransform::Normal,
                privacy_redacted: true,
            }),
            &[],
        )
        .await
        .expect("send privacy redacted frame");
    while hub.frame_version("w-1") < 2 {
        let _ = tokio::time::timeout(Duration::from_millis(100), sync_rx.changed()).await;
    }
    assert!(hub.window_entry("w-1").expect("w-1").privacy_redacted);
    let redacted = hub.take_pending_frame("w-1").expect("redacted frame");
    assert!(redacted.fds.is_empty());

    // 4b. PopupAnchor round-trip: visible popup appears under parent window, hidden removes it.
    let popup = PopupSurfaceState {
        popup_id: "p-1".to_string(),
        parent_window_id: "w-1".to_string(),
        rect: WindowRect {
            x: 12,
            y: 24,
            width: 180,
            height: 90,
        },
        visible: true,
    };
    server1
        .send_compositor_message(&CompositorToShellMessage::PopupAnchor(popup.clone()), &[])
        .await
        .expect("send visible popup anchor");
    let popup_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.popups_for_window("w-1").is_empty() {
        assert!(
            tokio::time::Instant::now() < popup_deadline,
            "timed out waiting for visible popup"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }
    assert_eq!(hub.popups_for_window("w-1"), vec![popup.clone()]);

    server1
        .send_compositor_message(
            &CompositorToShellMessage::PopupAnchor(PopupSurfaceState {
                visible: false,
                ..popup
            }),
            &[],
        )
        .await
        .expect("send hidden popup anchor");
    let popup_clear_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !hub.popups_for_window("w-1").is_empty() {
        assert!(
            tokio::time::Instant::now() < popup_clear_deadline,
            "timed out waiting for popup removal"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }

    // 5. Disconnect server1 + listener1: stale windows clear immediately; bind listener2 and
    // verify clean auto-reconnect re-attaches re-exported windows and handles WindowRemoved.
    drop(server1);
    drop(listener1);
    let clear_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.is_connected() || hub.window_entry("w-1").is_some() {
        assert!(
            tokio::time::Instant::now() < clear_deadline,
            "disconnect must clear stale window entries"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }

    let listener2 = SurfaceBridgeListener::bind(&sock_dir).expect("bind listener 2");
    let (server2, _) = tokio::time::timeout(Duration::from_secs(3), listener2.accept())
        .await
        .expect("reconnect accept timeout")
        .expect("accept 2");
    assert_eq!(
        server2.recv_shell_message().await.expect("recv hello 2"),
        hello
    );
    server2
        .send_compositor_message(
            &CompositorToShellMessage::HelloAck {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                compositor: "alan-comp".to_string(),
            },
            &[],
        )
        .await
        .expect("send hello_ack 2");
    // Compositor re-exports surviving window w-1 on reconnect.
    server2
        .send_compositor_message(
            &CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
                window_id: "w-1".to_string(),
                seq: 3,
                width: 2,
                height: 2,
                scale: 1.0,
                format: SurfacePixelFormat::Argb8888,
                buffer: SurfaceBufferKind::Shm {
                    stride: 8,
                    offset: 0,
                    size: 16,
                },
                content_rect: Some(WindowRect {
                    x: 1,
                    y: 0,
                    width: 1,
                    height: 2,
                }),
                transform: SurfaceTransform::Normal,
                privacy_redacted: false,
            }),
            &[backing.as_fd()],
        )
        .await
        .expect("re-export w-1 on reconnect");
    let reattach_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.window_entry("w-1").is_none() {
        assert!(
            tokio::time::Instant::now() < reattach_deadline,
            "timed out waiting for w-1 re-attachment on reconnect"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }
    server2
        .send_compositor_message(
            &CompositorToShellMessage::WindowRemoved {
                window_id: "w-1".to_string(),
            },
            &[],
        )
        .await
        .expect("send window removed");
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.window_entry("w-1").is_some() {
        assert!(
            tokio::time::Instant::now() < deadline2,
            "timed out waiting for w-1 removal"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), client_task).await;
}

#[test]
fn native_element_builder_typechecks_across_platforms() {
    let _ = super::external_window::build_native_element
        as fn(crate::state::Store, u64, String) -> nsh_core::element::NativeView;
}

#[cfg(unix)]
#[tokio::test]
async fn release_frame_survives_saturated_outbound_queue_and_preserves_exact_seqs() {
    let sock_dir = short_tmp_dir();
    let listener = SurfaceBridgeListener::bind(&sock_dir).expect("bind listener");
    let bridge_path = listener.socket_path().to_path_buf();

    let hub = Arc::new(ExternalWindowHub::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let client_bridge = bridge_path.clone();
    let client_hub = Arc::clone(&hub);
    let client_task = tokio::spawn(async move {
        ExternalWindowClient::connect_and_run_once(&client_bridge, client_hub, shutdown_rx).await
    });

    let (server, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("accept timeout")
        .expect("accept");
    let _hello = server.recv_shell_message().await.expect("recv hello");
    server
        .send_compositor_message(
            &CompositorToShellMessage::HelloAck {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                compositor: "alan-comp".to_string(),
            },
            &[],
        )
        .await
        .expect("send hello_ack");

    let mut sync_rx = hub.subscribe_sync();
    let connect_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !hub.is_connected() {
        assert!(
            tokio::time::Instant::now() < connect_deadline,
            "timed out waiting for hub connected"
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }

    // Flood outbound_tx well past OUTBOUND_QUEUE_CAPACITY while server isn't reading yet.
    let mut dropped_any_input = false;
    for idx in 0..2048u32 {
        let ok = hub.send_input(RoutedInputEvent::PointerMotion {
            window_id: "w-1".to_string(),
            x: f64::from(idx),
            y: 1.0,
            time_ms: idx,
        });
        if !ok {
            dropped_any_input = true;
        }
    }
    assert!(
        dropped_any_input,
        "expected bursty input to saturate bounded outbound_tx"
    );

    // Enqueue out-of-order exact ReleaseFrame seqs while outbound_tx is saturated.
    assert!(hub.send_release_frame("w-1", 3));
    assert!(hub.send_release_frame("w-1", 1));

    let mut seen_releases = std::collections::BTreeSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while seen_releases.len() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for ReleaseFrame seqs 1 & 3; saw {seen_releases:?}"
        );
        let msg = tokio::time::timeout(Duration::from_secs(1), server.recv_shell_message())
            .await
            .expect("recv timeout")
            .expect("recv shell message");
        if let ShellToCompositorMessage::ReleaseFrame { window_id, seq } = msg {
            assert_eq!(window_id, "w-1");
            seen_releases.insert(seq);
        }
    }
    assert_eq!(seen_releases.into_iter().collect::<Vec<_>>(), vec![1, 3]);

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), client_task).await;
}

#[cfg(unix)]
#[tokio::test]
async fn dismiss_window_prevents_recreation_releases_frames_and_writes_sys_win_close() {
    use std::future::Future;
    use std::pin::Pin;

    use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode, Qid, Stat, export_file_server};
    use tokio::io::BufReader;
    use tokio::net::UnixListener;

    type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
    type RecordedWrites = Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;

    struct MockSysWinFs {
        writes: RecordedWrites,
        fids: std::sync::Mutex<std::collections::HashMap<Fid, (String, Vec<u8>)>>,
    }

    impl FileServer for MockSysWinFs {
        fn walk<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            new_fid: Fid,
            names: &'life1 [String],
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let path = names.join("/");
                self.fids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(new_fid, (path, Vec::new()));
                Ok(Qid {
                    kind: FileKind::File,
                    version: 1,
                    path: 1,
                })
            })
        }
        fn open<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            _mode: OpenMode,
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                Ok(Qid {
                    kind: FileKind::File,
                    version: 1,
                    path: 1,
                })
            })
        }
        fn read<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            _offset: u64,
            _count: u32,
        ) -> BoxFut<'async_trait, Result<Vec<u8>, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(Vec::new()) })
        }
        fn write<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            _offset: u64,
            data: &'life1 [u8],
        ) -> BoxFut<'async_trait, Result<u32, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if let Some((_, buf)) = self
                    .fids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&fid)
                {
                    buf.extend_from_slice(data);
                }
                Ok(data.len() as u32)
            })
        }
        fn stat<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
        ) -> BoxFut<'async_trait, Result<Stat, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                Ok(Stat {
                    qid: Qid {
                        kind: FileKind::File,
                        version: 1,
                        path: 1,
                    },
                    name: "ctl".to_string(),
                    length: 0,
                    executable: false,
                    writable: true,
                })
            })
        }
        fn clunk<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if let Some((path, buf)) = self
                    .fids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&fid)
                    && !buf.is_empty()
                {
                    self.writes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((path, buf));
                }
                Ok(())
            })
        }
        fn remove<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
        ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(ErrorCode::NoAccess) })
        }
        fn create<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            _new_fid: Fid,
            _name: &'life1 str,
            _kind: FileKind,
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(ErrorCode::NoAccess) })
        }
    }

    let sock_dir = short_tmp_dir();
    let win_sock = sock_dir.path().join("sys-win.sock");
    let win_writes: RecordedWrites = Default::default();
    let win_listener = UnixListener::bind(&win_sock).expect("bind mock sys-win.sock");
    let mock_fs = Arc::new(MockSysWinFs {
        writes: Arc::clone(&win_writes),
        fids: Default::default(),
    });
    let win_server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = win_listener.accept().await {
            let fs = Arc::clone(&mock_fs);
            tokio::spawn(async move {
                let (r, w) = stream.into_split();
                let _ = export_file_server(fs, BufReader::new(r), w).await;
            });
        }
    });

    let listener = SurfaceBridgeListener::bind(&sock_dir).expect("bind bridge listener");
    let bridge_path = listener.socket_path().to_path_buf();
    let hub = Arc::new(ExternalWindowHub::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let client_bridge = bridge_path.clone();
    let client_hub = Arc::clone(&hub);
    let client_task = tokio::spawn(async move {
        ExternalWindowClient::connect_and_run_once(&client_bridge, client_hub, shutdown_rx).await
    });

    let (server, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("accept timeout")
        .expect("accept");
    let _ = server.recv_shell_message().await.expect("recv hello");
    server
        .send_compositor_message(
            &CompositorToShellMessage::HelloAck {
                protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
                compositor: "alan-comp".to_string(),
            },
            &[],
        )
        .await
        .expect("send hello_ack");

    let mut backing = tempfile::tempfile().expect("backing");
    backing.write_all(&[0u8; 16]).expect("write");
    let make_frame = |seq: u64| {
        CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
            window_id: "w-1".to_string(),
            seq,
            width: 2,
            height: 2,
            scale: 1.0,
            format: SurfacePixelFormat::Argb8888,
            buffer: SurfaceBufferKind::Shm {
                stride: 8,
                offset: 0,
                size: 16,
            },
            content_rect: None,
            transform: SurfaceTransform::Normal,
            privacy_redacted: false,
        })
    };

    let mut sync_rx = hub.subscribe_sync();
    server
        .send_compositor_message(&make_frame(1), &[backing.as_fd()])
        .await
        .expect("send frame 1");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.visible_window_entries().is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }

    // Report a live tile rect, then dismiss w-1: hidden from visible_window_entries,
    // emits ReleaseFrame(1) AND SetTileGeometry(visible: false, direct_scanout_eligible: false).
    assert!(hub.send_tile_geometry(
        "w-1",
        WindowRect {
            x: 40,
            y: 20,
            width: 640,
            height: 480,
        },
        true,
        true,
    ));
    assert_eq!(
        server
            .recv_shell_message()
            .await
            .expect("recv visible geom"),
        ShellToCompositorMessage::SetTileGeometry {
            window_id: "w-1".to_string(),
            width: 640,
            height: 480,
            screen_x: 40,
            screen_y: 20,
            visible: true,
            direct_scanout_eligible: true,
        }
    );

    let resolved_dir = hub.dismiss_window("w-1").expect("socket dir");
    assert_eq!(resolved_dir, sock_dir.path());
    assert!(hub.visible_window_entries().is_empty());
    let dismiss_msgs = [
        server.recv_shell_message().await.expect("recv dismiss 1"),
        server.recv_shell_message().await.expect("recv dismiss 2"),
    ];
    assert!(
        dismiss_msgs.contains(&ShellToCompositorMessage::ReleaseFrame {
            window_id: "w-1".to_string(),
            seq: 1,
        }),
        "expected ReleaseFrame(1), got {dismiss_msgs:?}"
    );
    assert!(
        dismiss_msgs.contains(&ShellToCompositorMessage::SetTileGeometry {
            window_id: "w-1".to_string(),
            width: 640,
            height: 480,
            screen_x: 40,
            screen_y: 20,
            visible: false,
            direct_scanout_eligible: false,
        }),
        "expected hidden SetTileGeometry, got {dismiss_msgs:?}"
    );

    // Direct send_tile_hidden (used by GTK widget drop/rebind) also sends visible: false.
    assert!(hub.send_tile_hidden("w-1"));
    assert_eq!(
        server
            .recv_shell_message()
            .await
            .expect("recv direct hidden"),
        ShellToCompositorMessage::SetTileGeometry {
            window_id: "w-1".to_string(),
            width: 640,
            height: 480,
            screen_x: 40,
            screen_y: 20,
            visible: false,
            direct_scanout_eligible: false,
        }
    );

    // Subsequent FrameReady ticks for dismissed w-1 do NOT recreate it and immediately release.
    server
        .send_compositor_message(&make_frame(2), &[backing.as_fd()])
        .await
        .expect("send frame 2");
    assert_eq!(
        server.recv_shell_message().await.expect("recv release 2"),
        ShellToCompositorMessage::ReleaseFrame {
            window_id: "w-1".to_string(),
            seq: 2,
        }
    );
    assert!(hub.visible_window_entries().is_empty());

    // Writing "close" to sys-win.sock targets windows/w-1/ctl.
    assert!(super::external_window::write_sys_win_close(&win_sock, "w-1").await);
    win_server_task.abort();
    assert_eq!(
        *win_writes.lock().unwrap_or_else(|e| e.into_inner()),
        vec![("windows/w-1/ctl".to_string(), b"close".to_vec())]
    );

    // WindowRemoved clears dismissed marker so a future rotated window "w-1" appears with swapped size.
    server
        .send_compositor_message(
            &CompositorToShellMessage::WindowRemoved {
                window_id: "w-1".to_string(),
            },
            &[],
        )
        .await
        .expect("send window removed");
    let remove_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.window_entry("w-1").is_some() {
        assert!(tokio::time::Instant::now() < remove_deadline);
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }
    let rotated_backing = tempfile::tempfile().expect("rotated backing");
    let mut rotated_file = rotated_backing;
    rotated_file.write_all(&[0u8; 32]).expect("write 4x2");
    server
        .send_compositor_message(
            &CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
                window_id: "w-1".to_string(),
                seq: 3,
                width: 4,
                height: 2,
                scale: 1.0,
                format: SurfacePixelFormat::Argb8888,
                buffer: SurfaceBufferKind::Shm {
                    stride: 16,
                    offset: 0,
                    size: 32,
                },
                content_rect: None,
                transform: SurfaceTransform::Rotate90,
                privacy_redacted: false,
            }),
            &[rotated_file.as_fd()],
        )
        .await
        .expect("send rotated frame 3");
    let reappear_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.visible_window_entries().is_empty() {
        assert!(tokio::time::Instant::now() < reappear_deadline);
        let _ = tokio::time::timeout(Duration::from_millis(50), sync_rx.changed()).await;
    }
    let rotated_entry = hub.window_entry("w-1").expect("rotated w-1");
    assert_eq!(
        (rotated_entry.width, rotated_entry.height),
        (2, 4),
        "Rotate90 without content_rect must report swapped dimensions"
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), client_task).await;
}
