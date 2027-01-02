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
    SurfacePixelFormat, WindowRect,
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
