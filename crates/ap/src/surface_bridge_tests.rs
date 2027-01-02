//! Integration & fail-closed security tests for the Shell-only `SCM_RIGHTS` surface bridge.

#![allow(clippy::expect_used, reason = "unit/integration test assertions")]

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;

use tempfile::TempDir;
use tokio::net::UnixStream;

use crate::surface_bridge::{
    CompositorToShellMessage, DmaBufPlane, MAX_ROUTED_TEXT_BYTES, MAX_SURFACE_BRIDGE_FDS,
    MAX_SURFACE_BRIDGE_MSG_BYTES, MAX_SURFACE_DIMENSION, PopupSurfaceState, RoutedInputEvent,
    SURFACE_BRIDGE_PROTOCOL_VERSION, SURFACE_BRIDGE_SOCKET_NAME, ShellToCompositorMessage,
    SurfaceBridgeError, SurfaceBridgeListener, SurfaceBridgeStream, SurfaceBufferKind,
    SurfaceFrameDescriptor, SurfacePixelFormat, SurfaceTransform, WindowRect,
};

fn make_short_socket_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("alan-sb-")
        .tempdir_in("/tmp")
        .unwrap_or_else(|err| panic!("create short /tmp socket dir: {err}"))
}

fn is_fd_cloexec(fd: BorrowedFd<'_>) -> bool {
    // Delegate to `scm_rights::is_cloexec` so tests remain 100% safe Rust.
    crate::scm_rights::is_cloexec(fd).unwrap_or(false)
}

#[tokio::test]
async fn shm_frame_round_trip_transfers_real_fd_with_cloexec_and_pixel_bytes() {
    let dir = make_short_socket_dir();
    let sock_dir = dir.path().join("sys");
    let listener = SurfaceBridgeListener::bind(&sock_dir).expect("bind listener");

    // Verify 0700 dir and 0600 socket permissions.
    let dir_mode = std::fs::metadata(&sock_dir)
        .expect("dir meta")
        .permissions()
        .mode()
        & 0o777;
    let sock_mode = std::fs::metadata(listener.socket_path())
        .expect("sock meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(sock_mode, 0o600);
    assert_eq!(
        listener.socket_path().file_name().and_then(|n| n.to_str()),
        Some(SURFACE_BRIDGE_SOCKET_NAME)
    );

    let sock_path = listener.socket_path().to_path_buf();
    let accept_task = tokio::spawn(async move { listener.accept().await });
    let client = SurfaceBridgeStream::connect(&sock_path)
        .await
        .expect("connect client");
    let (server, server_peer) = accept_task
        .await
        .expect("join accept")
        .expect("accept server");
    assert_eq!(server_peer.uid, client.peer_credentials().uid);

    // Handshake: Hello -> HelloAck.
    let hello = ShellToCompositorMessage::Hello {
        protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
        shell_name: "alan-gui".to_string(),
    };
    client.send_shell_message(&hello).await.expect("send hello");
    assert_eq!(
        server.recv_shell_message().await.expect("recv hello"),
        hello
    );

    let ack = CompositorToShellMessage::HelloAck {
        protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
        compositor: "alan-comp".to_string(),
    };
    server
        .send_compositor_message(&ack, &[])
        .await
        .expect("send ack");
    let (recv_ack, ack_fds) = client.recv_compositor_message().await.expect("recv ack");
    assert_eq!(recv_ack, ack);
    assert!(ack_fds.is_empty());

    // Create a real backing file holding 2x2 RGBA pixel bytes (16 bytes).
    let pixel_bytes: [u8; 16] = [
        0x11, 0x22, 0x33, 0xff, 0x44, 0x55, 0x66, 0xff, 0x77, 0x88, 0x99, 0xff, 0xaa, 0xbb, 0xcc,
        0xff,
    ];
    let mut backing = tempfile::tempfile().expect("create backing file");
    backing.write_all(&pixel_bytes).expect("write pixels");
    backing.flush().expect("flush pixels");

    let frame = CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
        window_id: "w-1".to_string(),
        seq: 7,
        width: 2,
        height: 2,
        scale: 2.0,
        format: SurfacePixelFormat::Argb8888,
        buffer: SurfaceBufferKind::Shm {
            stride: 8,
            offset: 0,
            size: 16,
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    });
    server
        .send_compositor_message(&frame, &[backing.as_fd()])
        .await
        .expect("send shm frame");

    let (recv_frame, recv_fds) = client.recv_compositor_message().await.expect("recv frame");
    assert_eq!(recv_frame, frame);
    assert_eq!(recv_fds.len(), 1);
    assert!(
        is_fd_cloexec(recv_fds[0].as_fd()),
        "received SCM_RIGHTS fd must have FD_CLOEXEC set"
    );

    // Read exact pixel bytes back from the received OwnedFd.
    let mut received_file = std::fs::File::from(recv_fds.into_iter().next().expect("1 fd"));
    received_file.seek(SeekFrom::Start(0)).expect("seek 0");
    let mut got = Vec::new();
    received_file.read_to_end(&mut got).expect("read pixels");
    assert_eq!(got, pixel_bytes);

    // PopupAnchor + WindowRemoved round-trip.
    let popup = CompositorToShellMessage::PopupAnchor(PopupSurfaceState {
        popup_id: "p-1".to_string(),
        parent_window_id: "w-1".to_string(),
        rect: WindowRect {
            x: 120,
            y: 80,
            width: 300,
            height: 240,
        },
        visible: true,
    });
    server
        .send_compositor_message(&popup, &[])
        .await
        .expect("send popup");
    let (recv_popup, popup_fds) = client.recv_compositor_message().await.expect("recv popup");
    assert_eq!(recv_popup, popup);
    assert!(popup_fds.is_empty());

    // Shell -> Compositor: SetTileGeometry, RouteInput (all variants), ReleaseFrame.
    let shell_msgs = vec![
        ShellToCompositorMessage::SetTileGeometry {
            window_id: "w-1".to_string(),
            width: 960,
            height: 1080,
            screen_x: 40,
            screen_y: 0,
            visible: true,
            direct_scanout_eligible: true,
        },
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::PointerMotion {
            window_id: "w-1".to_string(),
            x: 123.5,
            y: 456.25,
            time_ms: 1001,
        }),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::PointerButton {
            window_id: "w-1".to_string(),
            button: 0x110,
            pressed: true,
            time_ms: 1002,
        }),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::PointerAxis {
            window_id: "w-1".to_string(),
            dx: 0.0,
            dy: -15.0,
            time_ms: 1003,
        }),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::KeyboardFocus {
            window_id: Some("w-1".to_string()),
        }),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::Key {
            window_id: "w-1".to_string(),
            keycode: 28,
            pressed: true,
            time_ms: 1004,
        }),
        ShellToCompositorMessage::RouteInput(RoutedInputEvent::TextCommit {
            window_id: "w-1".to_string(),
            text: "hello alan".to_string(),
        }),
        ShellToCompositorMessage::ReleaseFrame {
            window_id: "w-1".to_string(),
            seq: 7,
        },
    ];
    for msg in &shell_msgs {
        client
            .send_shell_message(msg)
            .await
            .expect("send shell msg");
        assert_eq!(
            server.recv_shell_message().await.expect("recv shell msg"),
            *msg
        );
    }

    // Drop listener (moved into accept_task) already cleaned up socket file.
    assert!(
        !sock_path.exists(),
        "listener Drop must remove sys-surface-bridge.sock"
    );

    // Multi-plane DMA-BUF round-trip transfers 2 distinct fds with FD_CLOEXEC.
    let mut plane0 = tempfile::tempfile().expect("plane0");
    let mut plane1 = tempfile::tempfile().expect("plane1");
    plane0.write_all(b"plane-zero-data").expect("write p0");
    plane1.write_all(b"plane-one-data").expect("write p1");
    let dmabuf_frame = CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
        window_id: "w-1".to_string(),
        seq: 8,
        width: 4,
        height: 4,
        scale: 1.0,
        format: SurfacePixelFormat::Xrgb8888,
        buffer: SurfaceBufferKind::DmaBuf {
            fourcc: 0x3432_5258,
            modifier: 0x0100_0000_0000_0001,
            planes: vec![
                DmaBufPlane {
                    offset: 0,
                    stride: 16,
                },
                DmaBufPlane {
                    offset: 0,
                    stride: 16,
                },
            ],
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    });
    server
        .send_compositor_message(&dmabuf_frame, &[plane0.as_fd(), plane1.as_fd()])
        .await
        .expect("send 2-plane dmabuf");
    let (got_dma, dma_fds) = client
        .recv_compositor_message()
        .await
        .expect("recv 2-plane");
    assert_eq!(got_dma, dmabuf_frame);
    assert_eq!(dma_fds.len(), 2);
    assert!(is_fd_cloexec(dma_fds[0].as_fd()));
    assert!(is_fd_cloexec(dma_fds[1].as_fd()));

    // Closing the server yields clean `SurfaceBridgeError::Closed`.
    drop(server);
    assert!(matches!(
        client.recv_compositor_message().await,
        Err(SurfaceBridgeError::Closed)
    ));
}

#[tokio::test]
async fn privacy_redacted_frame_forbids_attached_fds_on_send_and_recv() {
    let (a, b) = UnixStream::pair().expect("unix pair");
    let server = SurfaceBridgeStream::from_unix_stream(a).expect("server stream");
    let client = SurfaceBridgeStream::from_unix_stream(b).expect("client stream");

    let dummy = tempfile::tempfile().expect("temp file");
    let redacted = CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
        window_id: "w-secret".to_string(),
        seq: 1,
        width: 100,
        height: 100,
        scale: 1.0,
        format: SurfacePixelFormat::Xrgb8888,
        buffer: SurfaceBufferKind::DmaBuf {
            fourcc: 0x3432_5258,
            modifier: 0,
            planes: vec![DmaBufPlane {
                offset: 0,
                stride: 400,
            }],
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: true,
    });

    // Sender refuses attaching an fd to a privacy_redacted frame.
    let err = server
        .send_compositor_message(&redacted, &[dummy.as_fd()])
        .await
        .expect_err("redacted frame with fd must fail");
    assert!(matches!(
        err,
        SurfaceBridgeError::FdCountMismatch {
            expected: 0,
            actual: 1
        }
    ));

    // Sending with 0 fds succeeds cleanly.
    server
        .send_compositor_message(&redacted, &[])
        .await
        .expect("redacted frame with 0 fds succeeds");
    let (got, fds) = client
        .recv_compositor_message()
        .await
        .expect("recv redacted frame");
    assert_eq!(got, redacted);
    assert!(fds.is_empty());

    // Even if a rogue peer bypasses typed send and attaches an fd raw, receiver fails closed.
    server
        .send_with_fds(&redacted, &[dummy.as_fd()])
        .await
        .expect("raw send");
    let recv_err = client
        .recv_compositor_message()
        .await
        .expect_err("receiver must reject fd on redacted frame");
    assert!(matches!(
        recv_err,
        SurfaceBridgeError::FdCountMismatch {
            expected: 0,
            actual: 1
        }
    ));
}

#[tokio::test]
async fn validation_bounds_and_fail_closed_guards_reject_malformed_inputs() {
    let (a, b) = UnixStream::pair().expect("unix pair");
    let server = SurfaceBridgeStream::from_unix_stream(a).expect("server stream");
    let client = SurfaceBridgeStream::from_unix_stream(b).expect("client stream");

    // 1. Invalid window_id (path traversal).
    let bad_id = ShellToCompositorMessage::ReleaseFrame {
        window_id: "../etc/passwd".to_string(),
        seq: 1,
    };
    assert!(matches!(
        client.send_shell_message(&bad_id).await,
        Err(SurfaceBridgeError::InvalidMessage(_))
    ));

    // 2. Oversized dimension > MAX_SURFACE_DIMENSION.
    let bad_dim = ShellToCompositorMessage::SetTileGeometry {
        window_id: "w-1".to_string(),
        width: MAX_SURFACE_DIMENSION + 1,
        height: 100,
        screen_x: 0,
        screen_y: 0,
        visible: true,
        direct_scanout_eligible: false,
    };
    assert!(matches!(
        client.send_shell_message(&bad_dim).await,
        Err(SurfaceBridgeError::InvalidMessage(_))
    ));

    // 3. >4 DMA-BUF planes rejected.
    let too_many_planes = CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
        window_id: "w-1".to_string(),
        seq: 2,
        width: 100,
        height: 100,
        scale: 1.0,
        format: SurfacePixelFormat::Argb8888,
        buffer: SurfaceBufferKind::DmaBuf {
            fourcc: 0x3432_5241,
            modifier: 0,
            planes: vec![
                DmaBufPlane {
                    offset: 0,
                    stride: 400
                };
                MAX_SURFACE_BRIDGE_FDS + 1
            ],
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    });
    assert!(matches!(
        too_many_planes.validate(),
        Err(SurfaceBridgeError::InvalidMessage(_))
    ));

    // 4. Raw send with >MAX_SURFACE_BRIDGE_FDS fds fails closed.
    let files: Vec<_> = (0..=MAX_SURFACE_BRIDGE_FDS)
        .map(|_| tempfile::tempfile().expect("tmp"))
        .collect();
    let borrowed: Vec<_> = files.iter().map(AsFd::as_fd).collect();
    assert!(matches!(
        server
            .send_with_fds(
                &CompositorToShellMessage::WindowRemoved {
                    window_id: "w-1".to_string()
                },
                &borrowed
            )
            .await,
        Err(SurfaceBridgeError::TooManyFds { count: 5, max: 4 })
    ));

    // 5. Oversized payload (>64 KiB) fails closed.
    let huge_text = "a".repeat(MAX_SURFACE_BRIDGE_MSG_BYTES + 64);
    assert!(matches!(
        server.send_with_fds(&huge_text, &[]).await,
        Err(SurfaceBridgeError::FrameTooLarge { .. })
    ));

    // 6. TextCommit exceeding MAX_ROUTED_TEXT_BYTES fails closed.
    let long_commit = ShellToCompositorMessage::RouteInput(RoutedInputEvent::TextCommit {
        window_id: "w-1".to_string(),
        text: "x".repeat(MAX_ROUTED_TEXT_BYTES + 1),
    });
    assert!(matches!(
        client.send_shell_message(&long_commit).await,
        Err(SurfaceBridgeError::InvalidMessage(_))
    ));

    // 7. Mismatched fd count on multi-plane DMA-BUF fails closed.
    let two_plane = CompositorToShellMessage::FrameReady(SurfaceFrameDescriptor {
        window_id: "w-1".to_string(),
        seq: 3,
        width: 100,
        height: 100,
        scale: 1.0,
        format: SurfacePixelFormat::Argb8888,
        buffer: SurfaceBufferKind::DmaBuf {
            fourcc: 0x3432_5241,
            modifier: 0,
            planes: vec![
                DmaBufPlane {
                    offset: 0,
                    stride: 400,
                },
                DmaBufPlane {
                    offset: 0,
                    stride: 400,
                },
            ],
        },
        content_rect: None,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    });
    assert!(matches!(
        server
            .send_compositor_message(&two_plane, &[files[0].as_fd()])
            .await,
        Err(SurfaceBridgeError::FdCountMismatch {
            expected: 2,
            actual: 1
        })
    ));
}

#[tokio::test]
async fn listener_rejects_mismatched_peer_uid_and_non_socket_path() {
    let dir = make_short_socket_dir();
    let sock_dir = dir.path().join("sys");
    std::fs::create_dir_all(&sock_dir).expect("mkdir");

    // 1. Existing regular file at sys-surface-bridge.sock must be refused.
    let regular = sock_dir.join(SURFACE_BRIDGE_SOCKET_NAME);
    std::fs::write(&regular, b"not a socket").expect("write regular file");
    assert!(
        SurfaceBridgeListener::bind(&sock_dir).is_err(),
        "bind must refuse replacing a non-socket file"
    );
    std::fs::remove_file(&regular).expect("remove regular file");

    // 2. Peer UID mismatch fails closed on accept.
    let mut listener = SurfaceBridgeListener::bind(&sock_dir).expect("bind listener");
    let sock_path = listener.socket_path().to_path_buf();
    listener.set_expected_uid_for_test(u32::MAX - 1);

    let accept_task = tokio::spawn(async move { listener.accept().await });
    let _client = UnixStream::connect(&sock_path).await.expect("raw connect");
    let res = accept_task.await.expect("join accept");
    assert!(matches!(
        res,
        Err(SurfaceBridgeError::PeerUidMismatch { .. })
    ));
}

#[tokio::test]
async fn second_listener_bind_fails_closed_with_addr_in_use_without_clobbering_live_socket() {
    let dir = make_short_socket_dir();
    let sock_dir = dir.path().join("sys");
    let listener1 = SurfaceBridgeListener::bind(&sock_dir).expect("bind first listener");
    let sock_path = listener1.socket_path().to_path_buf();

    // A second listener on the same socket_dir must fail closed with AddrInUse.
    let err = match SurfaceBridgeListener::bind(&sock_dir) {
        Ok(_) => panic!("second bind must fail while first listener is alive"),
        Err(err) => err,
    };
    assert!(
        matches!(&err, SurfaceBridgeError::Io(io_err) if io_err.kind() == std::io::ErrorKind::AddrInUse),
        "expected AddrInUse, got {err:?}"
    );

    // The first listener must still be live and accept connections cleanly.
    let accept_task = tokio::spawn(async move {
        let (_server, _creds) = listener1.accept().await.expect("accept on listener1");
        listener1
    });
    let _client = SurfaceBridgeStream::connect(&sock_path)
        .await
        .expect("connect to live listener1");
    let listener1 = accept_task.await.expect("join accept");

    // After dropping listener1, binding a fresh listener succeeds cleanly.
    drop(listener1);
    assert!(!sock_path.exists());
    let listener2 = SurfaceBridgeListener::bind(&sock_dir).expect("bind after drop");
    assert!(listener2.socket_path().exists());
}

#[tokio::test]
async fn cancelled_mid_frame_recv_poisons_stream_fail_closed_while_idle_cancel_stays_reusable() {
    use tokio::io::AsyncWriteExt;

    let (mut raw_peer, local) = UnixStream::pair().expect("unix pair");
    let stream = SurfaceBridgeStream::from_unix_stream(local).expect("wrap stream");

    // 1. Cancelling an idle recv before any byte arrives does NOT poison the stream.
    let idle_res = tokio::time::timeout(
        std::time::Duration::from_millis(30),
        stream.recv_shell_message(),
    )
    .await;
    assert!(idle_res.is_err(), "idle recv should time out cleanly");

    // Subsequent valid frame still succeeds.
    let hello = ShellToCompositorMessage::Hello {
        protocol_version: SURFACE_BRIDGE_PROTOCOL_VERSION,
        shell_name: "alan-gui".to_string(),
    };
    let payload = serde_json::to_vec(&hello).expect("serialize");
    raw_peer
        .write_all(&(payload.len() as u32).to_be_bytes())
        .await
        .expect("write len");
    raw_peer.write_all(&payload).await.expect("write payload");
    assert_eq!(
        stream
            .recv_shell_message()
            .await
            .expect("recv after idle cancel"),
        hello
    );

    // 2. Cancelling mid-frame (after 2 header bytes are consumed) poisons the receive stream.
    raw_peer
        .write_all(&[0, 0])
        .await
        .expect("write partial header");
    let mid_res = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        stream.recv_shell_message(),
    )
    .await;
    assert!(mid_res.is_err(), "partial header recv should time out");

    let poisoned_err = stream
        .recv_shell_message()
        .await
        .expect_err("subsequent recv after mid-frame cancel must fail closed");
    assert!(
        matches!(&poisoned_err, SurfaceBridgeError::Io(io_err) if io_err.kind() == std::io::ErrorKind::BrokenPipe),
        "expected BrokenPipe on poisoned stream, got {poisoned_err:?}"
    );
}

#[test]
fn content_rect_validation_enforces_non_negative_non_empty_in_bounds_crop() {
    let make_desc = |content_rect: Option<WindowRect>| SurfaceFrameDescriptor {
        window_id: "w-1".to_string(),
        seq: 1,
        width: 100,
        height: 80,
        scale: 1.0,
        format: SurfacePixelFormat::Argb8888,
        buffer: SurfaceBufferKind::DmaBuf {
            fourcc: 0x3432_5241,
            modifier: 0,
            planes: vec![DmaBufPlane {
                offset: 0,
                stride: 400,
            }],
        },
        content_rect,
        transform: SurfaceTransform::Normal,
        privacy_redacted: false,
    };

    assert!(make_desc(None).validate().is_ok());
    assert!(
        make_desc(Some(WindowRect {
            x: 10,
            y: 8,
            width: 90,
            height: 72,
        }))
        .validate()
        .is_ok()
    );

    // Negative x/y, zero width/height, or overflowing x+width / y+height must fail closed.
    for invalid in [
        WindowRect {
            x: -1,
            y: 0,
            width: 50,
            height: 50,
        },
        WindowRect {
            x: 0,
            y: -2,
            width: 50,
            height: 50,
        },
        WindowRect {
            x: 0,
            y: 0,
            width: 0,
            height: 50,
        },
        WindowRect {
            x: 0,
            y: 0,
            width: 50,
            height: 0,
        },
        WindowRect {
            x: 20,
            y: 0,
            width: 81,
            height: 50,
        },
        WindowRect {
            x: 0,
            y: 10,
            width: 50,
            height: 71,
        },
    ] {
        assert!(
            matches!(
                make_desc(Some(invalid)).validate(),
                Err(SurfaceBridgeError::InvalidMessage(_))
            ),
            "expected invalid content_rect {invalid:?} to be rejected"
        );
    }

    // Wire JSON backward compatibility: missing content_rect deserializes as None and skips null.
    let no_crop_json = serde_json::to_string(&make_desc(None)).expect("serialize None");
    assert!(!no_crop_json.contains("content_rect"));
    let parsed: SurfaceFrameDescriptor = serde_json::from_str(&no_crop_json).expect("deserialize");
    assert_eq!(parsed.content_rect, None);
    assert_eq!(parsed.transform, SurfaceTransform::Normal);
    assert!(!no_crop_json.contains("transform"));

    // Rotated 90° buffer (100x80 raw -> 80x100 post-transform): content_rect validates against 80x100.
    let mut rotated = make_desc(Some(WindowRect {
        x: 0,
        y: 10,
        width: 80,
        height: 90,
    }));
    rotated.transform = SurfaceTransform::Rotate90;
    assert!(rotated.validate().is_ok());

    let mut rotated_oob = make_desc(Some(WindowRect {
        x: 0,
        y: 0,
        width: 81,
        height: 80,
    }));
    rotated_oob.transform = SurfaceTransform::Rotate270;
    assert!(matches!(
        rotated_oob.validate(),
        Err(SurfaceBridgeError::InvalidMessage(_))
    ));

    let rotated_json = serde_json::to_string(&rotated).expect("serialize rotated");
    assert!(rotated_json.contains("\"transform\":\"rotate90\""));
    let parsed_rotated: SurfaceFrameDescriptor =
        serde_json::from_str(&rotated_json).expect("deserialize rotated");
    assert_eq!(parsed_rotated.transform, SurfaceTransform::Rotate90);
}
