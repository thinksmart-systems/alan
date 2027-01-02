//! Cross-platform behavior & fail-closed security tests for `alan-greeter` (`ADR-0076`).

#![allow(clippy::expect_used, reason = "unit/integration test assertions")]

use std::path::PathBuf;
use std::time::Duration;

use super::auth::{
    LockVerifier, LockVerifyOutcome, MockLockVerifier, UnixChkpwdVerifier, validate_username,
};
use super::greetd::{
    GreetdAuthMessageType, GreetdClientError, GreetdErrorType, GreetdRequest, GreetdResponse,
    MAX_GREETD_MESSAGE_BYTES, encode_request, validate_request,
};
use super::lock_render::{
    LockKeyAction, LockKeyModifiers, LockVisualState, MAX_LOCK_SURFACE_DIM,
    evdev_keycode_to_action, render_lock_frame,
};
use super::state::{AuthPromptKind, GreeterViewState, SecretBuffer};
use super::{
    CliAction, CompositorChoice, DEFAULT_SESSION_LAUNCHER, GREETER_BACKDROP_RGB, GreeterConfig,
    GreeterMode, parse_cli_args,
};

#[test]
fn cli_parser_handles_defaults_options_help_version_and_rejects_bad_inputs() {
    assert_eq!(
        parse_cli_args(Vec::<&str>::new()),
        Ok(CliAction::Run(GreeterConfig {
            mode: GreeterMode::Greeter,
            default_compositor: CompositorChoice::AlanComp,
            session_launcher: PathBuf::from(DEFAULT_SESSION_LAUNCHER),
        }))
    );

    assert_eq!(
        parse_cli_args([
            "--mode",
            "lock",
            "--default-compositor",
            "niri",
            "--session-launcher",
            "/opt/alan/start.sh",
        ]),
        Ok(CliAction::Run(GreeterConfig {
            mode: GreeterMode::Lock,
            default_compositor: CompositorChoice::Niri,
            session_launcher: PathBuf::from("/opt/alan/start.sh"),
        }))
    );

    assert_eq!(parse_cli_args(["--help"]), Ok(CliAction::Help));
    assert_eq!(parse_cli_args(["-V"]), Ok(CliAction::Version));

    assert!(parse_cli_args(["--mode", "tty"]).is_err());
    assert!(parse_cli_args(["--mode"]).is_err());
    assert!(parse_cli_args(["--default-compositor", "sway"]).is_err());
    assert!(parse_cli_args(["--session-launcher", "relative/start.sh"]).is_err());
    assert!(parse_cli_args(["--session-launcher", "/bad\0path"]).is_err());
    assert!(parse_cli_args(["--unknown-flag"]).is_err());
}

#[test]
fn session_command_and_env_target_alan_comp_or_niri_without_shell() {
    let cfg = GreeterConfig::default();
    assert_eq!(
        cfg.session_command(CompositorChoice::AlanComp),
        vec![DEFAULT_SESSION_LAUNCHER, "--compositor", "alan-comp"]
    );
    assert_eq!(
        cfg.session_env(CompositorChoice::AlanComp),
        vec!["ALAN_OS_COMPOSITOR=alan-comp"]
    );
    assert_eq!(
        cfg.session_command(CompositorChoice::Niri),
        vec![DEFAULT_SESSION_LAUNCHER, "--compositor", "niri"]
    );
    assert_eq!(
        cfg.session_env(CompositorChoice::Niri),
        vec!["ALAN_OS_COMPOSITOR=niri"]
    );
}

#[test]
fn view_state_clears_secrets_redacts_debug_and_separates_greeter_and_lock_modes() {
    let mut greeter = GreeterViewState::new(GreeterMode::Greeter, CompositorChoice::AlanComp, "");
    greeter.set_username("alice");
    greeter.replace_secret("hunter2!");
    assert_eq!(greeter.masked_dots(), 8);

    // Debug output MUST NEVER contain the secret value.
    let debug_str = format!("{greeter:?}");
    assert!(!debug_str.contains("hunter2!"));
    assert!(debug_str.contains("[REDACTED"));

    // Greeter mode allows discreet compositor fallback toggle.
    greeter.toggle_compositor();
    assert_eq!(greeter.compositor, CompositorChoice::Niri);
    greeter.toggle_compositor();
    assert_eq!(greeter.compositor, CompositorChoice::AlanComp);

    // Submitting moves & clears the UI secret buffer immediately and marks busy.
    let payload = greeter.begin_submit().expect("submit");
    assert_eq!(payload.username, "alice");
    assert_eq!(payload.secret.as_str(), "hunter2!");
    assert!(greeter.secret_is_empty());
    assert_eq!(greeter.masked_dots(), 0);
    assert!(greeter.busy);
    assert!(greeter.begin_submit().is_err());

    // Auth challenge & failure always clear secret and reset busy.
    greeter.apply_auth_prompt(AuthPromptKind::Visible, "Enter OTP:");
    assert!(!greeter.busy);
    greeter.replace_secret("123456");
    greeter.apply_failure("Authentication failed");
    assert!(greeter.secret_is_empty());
    assert_eq!(greeter.error.as_deref(), Some("Authentication failed"));

    // Lock mode locks username and ignores compositor toggle.
    let mut lock = GreeterViewState::new(GreeterMode::Lock, CompositorChoice::AlanComp, "morris");
    lock.set_username("root");
    assert_eq!(lock.username, "morris");
    lock.toggle_compositor();
    assert_eq!(lock.compositor, CompositorChoice::AlanComp);
    assert!(lock.begin_submit().is_err(), "empty lock password rejected");
    assert!(lock.push_secret_char('a'));
    assert!(lock.push_secret_char('b'));
    assert!(lock.pop_secret_char());
    assert_eq!(lock.secret_char_len(), 1);
    let lock_payload = lock.begin_submit().expect("lock submit");
    assert_eq!(lock_payload.secret.as_str(), "a");
    lock.apply_success();
    assert!(lock.authenticated);
    assert!(lock.secret_is_empty());
}

#[test]
fn greetd_request_validation_and_redacted_debug() {
    let secret_req = GreetdRequest::PostAuthMessageResponse {
        response: Some("super-secret-pw".to_string()),
    };
    let dbg = format!("{secret_req:?}");
    assert!(!dbg.contains("super-secret-pw"));
    assert!(dbg.contains("[REDACTED]"));

    assert!(
        validate_request(&GreetdRequest::CreateSession {
            username: "".into()
        })
        .is_err()
    );
    assert!(
        validate_request(&GreetdRequest::CreateSession {
            username: "bad\0user".into()
        })
        .is_err()
    );
    assert!(
        validate_request(&GreetdRequest::StartSession {
            cmd: vec![],
            env: vec![],
        })
        .is_err()
    );
    assert!(encode_request(&GreetdRequest::CancelSession).is_ok());
}

#[cfg(unix)]
async fn read_mock_greetd_req(stream: &mut tokio::net::UnixStream) -> GreetdRequest {
    use tokio::io::AsyncReadExt;
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await.expect("read req hdr");
    let len = u32::from_ne_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await.expect("read req body");
    serde_json::from_slice(&buf).expect("parse req json")
}

#[cfg(unix)]
async fn write_mock_greetd_resp(stream: &mut tokio::net::UnixStream, resp: &GreetdResponse) {
    use tokio::io::AsyncWriteExt;
    let body = serde_json::to_vec(resp).expect("serialize resp");
    let len = (body.len() as u32).to_ne_bytes();
    stream.write_all(&len).await.expect("write resp len");
    stream.write_all(&body).await.expect("write resp body");
    stream.flush().await.expect("flush resp");
}

#[cfg(unix)]
#[tokio::test]
async fn greetd_client_handles_happy_path_multistep_pam_wrong_password_and_oversized_frame() {
    use super::greetd::GreetdClient;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;

    let tmp = tempfile::Builder::new()
        .prefix("alan-greetd-")
        .tempdir_in("/tmp")
        .expect("tempdir");

    // 1. Non-socket path fails closed.
    let regular_file = tmp.path().join("not-a-socket");
    std::fs::write(&regular_file, b"nope").expect("write file");
    assert!(matches!(
        GreetdClient::connect(&regular_file).await,
        Err(GreetdClientError::InvalidSocketPath(_))
    ));

    // 2. Multi-step PAM happy path (Info -> Secret password -> Visible OTP -> StartSession niri).
    let sock1 = tmp.path().join("greetd-1.sock");
    let listener1 = UnixListener::bind(&sock1).expect("bind sock1");
    let server1 = tokio::spawn(async move {
        let (mut s, _) = listener1.accept().await.expect("accept 1");
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::CreateSession {
                username: "morris".to_string(),
            }
        );
        write_mock_greetd_resp(
            &mut s,
            &GreetdResponse::AuthMessage {
                auth_message_type: GreetdAuthMessageType::Info,
                auth_message: "Welcome to AlanOS".to_string(),
            },
        )
        .await;
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::PostAuthMessageResponse { response: None }
        );
        write_mock_greetd_resp(
            &mut s,
            &GreetdResponse::AuthMessage {
                auth_message_type: GreetdAuthMessageType::Secret,
                auth_message: "Password:".to_string(),
            },
        )
        .await;
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::PostAuthMessageResponse {
                response: Some("pw-123".to_string()),
            }
        );
        write_mock_greetd_resp(
            &mut s,
            &GreetdResponse::AuthMessage {
                auth_message_type: GreetdAuthMessageType::Visible,
                auth_message: "OTP:".to_string(),
            },
        )
        .await;
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::PostAuthMessageResponse {
                response: Some("654321".to_string()),
            }
        );
        write_mock_greetd_resp(&mut s, &GreetdResponse::Success).await;
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::StartSession {
                cmd: vec![
                    DEFAULT_SESSION_LAUNCHER.to_string(),
                    "--compositor".to_string(),
                    "niri".to_string(),
                ],
                env: vec!["ALAN_OS_COMPOSITOR=niri".to_string()],
            }
        );
        write_mock_greetd_resp(&mut s, &GreetdResponse::Success).await;
    });

    let cfg = GreeterConfig::default();
    let mut client1 = GreetdClient::connect(&sock1).await.expect("connect 1");
    let mut notices = Vec::new();
    let mut answers = std::collections::VecDeque::from([
        SecretBuffer::from_str_secret("pw-123"),
        SecretBuffer::from_str_secret("654321"),
    ]);
    client1
        .authenticate_and_start(
            "morris",
            cfg.session_command(CompositorChoice::Niri),
            cfg.session_env(CompositorChoice::Niri),
            |kind, msg| notices.push((kind, msg.to_string())),
            |_kind, _msg| answers.pop_front(),
        )
        .await
        .expect("multi-step PAM start_session");
    assert_eq!(
        notices,
        vec![(GreetdAuthMessageType::Info, "Welcome to AlanOS".to_string())]
    );
    server1.await.expect("server1 join");

    // 3. Wrong password returns AuthFailed and sends CancelSession automatically.
    let sock2 = tmp.path().join("greetd-2.sock");
    let listener2 = UnixListener::bind(&sock2).expect("bind sock2");
    let server2 = tokio::spawn(async move {
        let (mut s, _) = listener2.accept().await.expect("accept 2");
        let _ = read_mock_greetd_req(&mut s).await;
        write_mock_greetd_resp(
            &mut s,
            &GreetdResponse::AuthMessage {
                auth_message_type: GreetdAuthMessageType::Secret,
                auth_message: "Password:".to_string(),
            },
        )
        .await;
        let _ = read_mock_greetd_req(&mut s).await;
        write_mock_greetd_resp(
            &mut s,
            &GreetdResponse::Error {
                error_type: GreetdErrorType::AuthError,
                description: "Incorrect password".to_string(),
            },
        )
        .await;
        assert_eq!(
            read_mock_greetd_req(&mut s).await,
            GreetdRequest::CancelSession
        );
        write_mock_greetd_resp(&mut s, &GreetdResponse::Success).await;
    });

    let mut client2 = GreetdClient::connect(&sock2).await.expect("connect 2");
    let err = client2
        .authenticate_and_start(
            "morris",
            cfg.session_command(CompositorChoice::AlanComp),
            cfg.session_env(CompositorChoice::AlanComp),
            |_, _| {},
            |_, _| Some(SecretBuffer::from_str_secret("wrong")),
        )
        .await
        .expect_err("wrong password must fail");
    assert!(matches!(err, GreetdClientError::AuthFailed(ref d) if d == "Incorrect password"));
    server2.await.expect("server2 join");

    // 4. Oversized (> 64 KiB) response frame fails closed before allocation.
    let sock3 = tmp.path().join("greetd-3.sock");
    let listener3 = UnixListener::bind(&sock3).expect("bind sock3");
    let server3 = tokio::spawn(async move {
        let (mut s, _) = listener3.accept().await.expect("accept 3");
        let _ = read_mock_greetd_req(&mut s).await;
        let huge_len = ((MAX_GREETD_MESSAGE_BYTES + 1024) as u32).to_ne_bytes();
        s.write_all(&huge_len).await.expect("write huge len");
        s.flush().await.expect("flush huge len");
    });

    let mut client3 = GreetdClient::connect(&sock3).await.expect("connect 3");
    let err3 = client3
        .roundtrip(&GreetdRequest::CancelSession)
        .await
        .expect_err("oversized frame must fail");
    assert!(matches!(err3, GreetdClientError::FrameTooLarge { .. }));
    server3.await.expect("server3 join");
}

#[test]
fn lock_verifier_validates_username_and_pipes_secret_via_stdin_never_argv() {
    assert!(validate_username("morris").is_ok());
    assert!(validate_username("user_1.test-ok").is_ok());
    assert!(validate_username("").is_err());
    assert!(validate_username("-root").is_err());
    assert!(validate_username("../etc/passwd").is_err());
    assert!(validate_username("bad\0user").is_err());

    let mock = MockLockVerifier::new("morris", "correct-horse");
    assert_eq!(
        mock.verify("morris", &SecretBuffer::from_str_secret("correct-horse")),
        LockVerifyOutcome::Unlocked
    );
    assert!(matches!(
        mock.verify("morris", &SecretBuffer::from_str_secret("wrong")),
        LockVerifyOutcome::Denied(_)
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let helper = tmp.path().join("fake-unix-chkpwd.sh");
        // Verifies argv is strictly `<username> nullok`, password is NOT in argv, and stdin carries
        // the NUL-terminated password.
        let script = r#"#!/bin/sh
if [ "$1" != "morris" ] || [ "$2" != "nullok" ] || [ "$#" -ne 2 ]; then
  exit 2
fi
pw="$(tr -d '\0')"
if [ "$pw" = "my-stdin-secret" ]; then
  exit 0
fi
exit 1
"#;
        std::fs::write(&helper, script).expect("write helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))
            .expect("chmod helper");

        let verifier =
            UnixChkpwdVerifier::with_helper_path(&helper).with_timeout(Duration::from_secs(3));
        assert_eq!(
            verifier.verify("morris", &SecretBuffer::from_str_secret("my-stdin-secret")),
            LockVerifyOutcome::Unlocked
        );
        assert!(matches!(
            verifier.verify("morris", &SecretBuffer::from_str_secret("wrong-secret")),
            LockVerifyOutcome::Denied(_)
        ));
        assert!(matches!(
            verifier.verify("-evil", &SecretBuffer::from_str_secret("my-stdin-secret")),
            LockVerifyOutcome::Denied(_)
        ));
    }
}

#[test]
fn lock_renderer_draws_exact_backdrop_dots_error_and_evdev_keymap() {
    assert!(
        render_lock_frame(
            0,
            100,
            LockVisualState {
                dot_count: 0,
                busy: false,
                has_error: false
            }
        )
        .is_none()
    );
    assert!(
        render_lock_frame(
            MAX_LOCK_SURFACE_DIM + 1,
            100,
            LockVisualState {
                dot_count: 0,
                busy: false,
                has_error: false
            }
        )
        .is_none()
    );

    let idle = render_lock_frame(
        640,
        480,
        LockVisualState {
            dot_count: 0,
            busy: false,
            has_error: false,
        },
    )
    .expect("idle frame");
    assert_eq!(idle.stride, 640 * 4);
    assert_eq!(idle.pixels.len(), 640 * 480 * 4);
    // Corner pixel matches unified #0c0e11 backdrop in ARGB8888 little-endian (B, G, R, A).
    let expected_bg = [
        (GREETER_BACKDROP_RGB & 0xff) as u8,
        ((GREETER_BACKDROP_RGB >> 8) & 0xff) as u8,
        ((GREETER_BACKDROP_RGB >> 16) & 0xff) as u8,
        0xff,
    ];
    assert_eq!(&idle.pixels[0..4], &expected_bg);

    let typed = render_lock_frame(
        640,
        480,
        LockVisualState {
            dot_count: 6,
            busy: false,
            has_error: false,
        },
    )
    .expect("typed frame");
    assert_ne!(idle.pixels, typed.pixels);

    let err_frame = render_lock_frame(
        640,
        480,
        LockVisualState {
            dot_count: 0,
            busy: false,
            has_error: true,
        },
    )
    .expect("error frame");
    assert_ne!(idle.pixels, err_frame.pixels);

    // Linux evdev keycode mapping checks.
    let plain = LockKeyModifiers::default();
    let shift = LockKeyModifiers {
        shift: true,
        ..Default::default()
    };
    let caps = LockKeyModifiers {
        caps_lock: true,
        ..Default::default()
    };
    let shift_caps = LockKeyModifiers {
        shift: true,
        caps_lock: true,
        ctrl: false,
    };
    let ctrl = LockKeyModifiers {
        ctrl: true,
        ..Default::default()
    };
    assert_eq!(evdev_keycode_to_action(30, plain), LockKeyAction::Char('a'));
    assert_eq!(evdev_keycode_to_action(30, shift), LockKeyAction::Char('A'));
    assert_eq!(evdev_keycode_to_action(30, caps), LockKeyAction::Char('A'));
    assert_eq!(
        evdev_keycode_to_action(30, shift_caps),
        LockKeyAction::Char('a')
    );
    assert_eq!(evdev_keycode_to_action(2, plain), LockKeyAction::Char('1'));
    assert_eq!(evdev_keycode_to_action(2, shift), LockKeyAction::Char('!'));
    assert_eq!(evdev_keycode_to_action(14, plain), LockKeyAction::Backspace);
    assert_eq!(evdev_keycode_to_action(28, plain), LockKeyAction::Submit);
    assert_eq!(evdev_keycode_to_action(96, plain), LockKeyAction::Submit);
    assert_eq!(evdev_keycode_to_action(1, plain), LockKeyAction::Clear);
    assert_eq!(evdev_keycode_to_action(22, ctrl), LockKeyAction::Clear);
}

#[cfg(target_os = "linux")]
#[test]
fn lock_session_fails_closed_when_wayland_connection_closes() {
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    let (client_sock, server_sock) = UnixStream::pair().expect("unix pair");
    drop(server_sock);
    let conn = wayland_client::Connection::from_socket(client_sock).expect("wayland conn");
    let verifier = Arc::new(MockLockVerifier::new("morris", "secret"));
    let res = super::lock_linux::run_lock_session_with_verifier(
        conn,
        GreeterConfig::default(),
        "morris".to_string(),
        verifier,
    );
    assert!(
        res.is_err(),
        "lock session must fail closed when Wayland socket closes"
    );
}
