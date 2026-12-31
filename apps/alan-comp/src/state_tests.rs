use super::*;

#[tokio::test]
async fn backend_emits_commands_and_enforces_honest_step3_posture() {
    let (backend, mut rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));

    let sec = backend
        .security_status()
        .await
        .unwrap_or_else(|e| panic!("sec status: {e:?}"));
    assert_eq!(sec.compositor, "alan-comp");
    assert!(sec.backend_connected);
    assert_eq!(sec.secure_input, SecureInputState::Unverifiable);
    assert_eq!(sec.secure_input_reason, ALAN_COMP_MVP_SECURE_INPUT_REASON);
    assert!(!sec.privacy_shield_enforced);
    assert!(!sec.native_overlay_supported);

    let inp = backend
        .input_status()
        .await
        .unwrap_or_else(|e| panic!("input status: {e:?}"));
    assert!(!inp.virtual_seat_supported);

    backend
        .handle_key_action(KeyAction::SpawnTerminal)
        .await
        .unwrap_or_else(|e| panic!("spawn terminal: {e:?}"));
    assert_eq!(
        rx.try_recv(),
        Ok(CompositorCommand::SpawnTerminal {
            argv: vec!["foot".into()]
        })
    );

    backend
        .handle_key_action(KeyAction::EmergencyRevokeAll)
        .await
        .unwrap_or_else(|e| panic!("revoke all: {e:?}"));
    assert_eq!(rx.try_recv(), Ok(CompositorCommand::EmergencyRevokeAll));
}

#[tokio::test]
async fn display_mode_scale_dpms_and_brightness_mutations_emit_commands() {
    let (backend, mut rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));

    backend
        .display_ctl(DisplayControlCommand::SetMode {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            mode: "2560x1440@120Hz".into(),
        })
        .await
        .unwrap_or_else(|e| panic!("set mode: {e:?}"));
    let out = backend
        .display_output(DEFAULT_HEADLESS_OUTPUT)
        .await
        .unwrap_or_else(|e| panic!("display output: {e:?}"));
    assert_eq!(out.width, 2560);
    assert_eq!(out.height, 1440);
    assert_eq!(out.refresh_mhz, 120_000);
    assert_eq!(
        rx.try_recv(),
        Ok(CompositorCommand::SetMode {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            width: 2560,
            height: 1440,
            refresh_mhz: 120_000,
            mode: "2560x1440@120Hz".into(),
        })
    );

    backend
        .display_ctl(DisplayControlCommand::SetMode {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            mode: "auto".into(),
        })
        .await
        .unwrap_or_else(|e| panic!("auto mode: {e:?}"));
    let reset = backend
        .display_output(DEFAULT_HEADLESS_OUTPUT)
        .await
        .unwrap_or_else(|e| panic!("display output: {e:?}"));
    assert_eq!(reset.width, DEFAULT_HEADLESS_WIDTH);
    assert_eq!(reset.height, DEFAULT_HEADLESS_HEIGHT);
    assert_eq!(reset.refresh_mhz, DEFAULT_HEADLESS_REFRESH_MHZ);

    // Sub-millihertz refresh rates that round to 0 mHz must fail closed.
    assert_eq!(
        backend
            .display_ctl(DisplayControlCommand::SetMode {
                output: DEFAULT_HEADLESS_OUTPUT.into(),
                mode: "1920x1080@0.0001Hz".into(),
            })
            .await,
        Err(ErrorCode::BadRequest)
    );
}

#[tokio::test]
async fn clamped_focus_column_delta_does_not_emit_spurious_event_or_command() {
    let (backend, mut rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 32);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));
    backend
        .add_window(WindowInput {
            id: "w-1".into(),
            app_id: "app.one".into(),
            title: "One".into(),
            pid: Some(100),
            cgroup: None,
            alan_process: None,
            output: None,
            width_ratio: None,
            privacy_shield: PrivacyShieldMode::Normal,
        })
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));

    let events_before = backend.events(SysDomain::Win).byte_len();
    backend
        .handle_key_action(KeyAction::FocusColumnPrev)
        .await
        .unwrap_or_else(|e| panic!("clamped prev: {e:?}"));
    backend
        .handle_key_action(KeyAction::FocusColumnNext)
        .await
        .unwrap_or_else(|e| panic!("clamped next: {e:?}"));
    assert_eq!(backend.events(SysDomain::Win).byte_len(), events_before);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn emergency_revoke_preempts_full_queue_and_regular_commands_fail_closed_without_mutation() {
    let (backend, mut rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 1);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));
    backend
        .add_window(WindowInput {
            id: "w-1".into(),
            app_id: "app.one".into(),
            title: "One".into(),
            pid: Some(100),
            cgroup: None,
            alan_process: None,
            output: None,
            width_ratio: None,
            privacy_shield: PrivacyShieldMode::Normal,
        })
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));

    // Fill the capacity-1 regular queue.
    backend
        .handle_key_action(KeyAction::SpawnTerminal)
        .await
        .unwrap_or_else(|e| panic!("fill queue: {e:?}"));

    // Regular commands fail closed with RateLimited WITHOUT mutating backend state.
    assert_eq!(
        backend
            .display_ctl(DisplayControlCommand::SetBrightness {
                output: DEFAULT_HEADLESS_OUTPUT.into(),
                percent: 25,
            })
            .await,
        Err(ErrorCode::RateLimited)
    );
    assert_eq!(
        backend
            .display_output(DEFAULT_HEADLESS_OUTPUT)
            .await
            .unwrap_or_else(|e| panic!("read output: {e:?}"))
            .brightness_percent,
        Some(100)
    );
    assert_eq!(
        backend
            .clipboard_ctl(ClipboardControlCommand::SetText("blocked".into()))
            .await,
        Err(ErrorCode::RateLimited)
    );
    assert_eq!(
        backend
            .clipboard_status()
            .await
            .unwrap_or_else(|e| panic!("clip status: {e:?}"))
            .change_count,
        0
    );
    assert_eq!(
        backend
            .win_ctl(WinControlCommand::Close {
                window_id: "w-1".into()
            })
            .await,
        Err(ErrorCode::RateLimited)
    );
    assert!(backend.window_meta("w-1").await.is_ok());

    // Emergency revocation ALWAYS succeeds even when regular queue is full and preempts regular commands.
    assert_eq!(
        backend
            .handle_key_action(KeyAction::EmergencyRevokeAll)
            .await,
        Ok(())
    );
    assert_eq!(rx.recv().await, Some(CompositorCommand::EmergencyRevokeAll));
    assert_eq!(
        rx.try_recv(),
        Ok(CompositorCommand::SpawnTerminal {
            argv: vec!["foot".into()]
        })
    );

    // Dropping the receiver causes subsequent regular AND emergency commands to report Io without
    // mutating regular state (while emergency revocation still revokes local state fail-closed).
    drop(rx);
    assert_eq!(
        backend
            .display_ctl(DisplayControlCommand::Dpms {
                output: DEFAULT_HEADLESS_OUTPUT.into(),
                on: false,
            })
            .await,
        Err(ErrorCode::Io)
    );
    assert_eq!(
        backend
            .display_output(DEFAULT_HEADLESS_OUTPUT)
            .await
            .unwrap_or_else(|e| panic!("read output after closed: {e:?}"))
            .dpms_on,
        Some(true)
    );
    assert_eq!(
        backend
            .security_ctl(SecurityControlCommand::RevokeAll)
            .await,
        Err(ErrorCode::Io)
    );
}

#[tokio::test]
async fn close_retains_mapped_window_for_command_consumers_until_unmap_and_removes_in_headless() {
    let sample_win = |id: &str| WindowInput {
        id: id.into(),
        app_id: format!("app.{id}"),
        title: format!("Window {id}"),
        pid: Some(200),
        cgroup: None,
        alan_process: None,
        output: None,
        width_ratio: None,
        privacy_shield: PrivacyShieldMode::Normal,
    };

    // 1. Command-backed mode emits CloseWindow without prematurely removing from LayoutEngine.
    let (backed, mut rx) = AlanCompBackend::with_command_channel(AlanCompConfig::default(), 8);
    backed
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register output: {e:?}"));
    backed
        .add_window(sample_win("w-1"))
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));
    let events_before = backed.events(SysDomain::Win).byte_len();

    assert_eq!(
        backed
            .win_ctl(WinControlCommand::Close {
                window_id: "w-1".into()
            })
            .await,
        Ok(())
    );
    assert_eq!(
        rx.try_recv(),
        Ok(CompositorCommand::CloseWindow {
            window_id: "w-1".into()
        })
    );
    assert!(backed.window_meta("w-1").await.is_ok());
    assert_eq!(backed.events(SysDomain::Win).byte_len(), events_before);

    // Subsequent compositor unmap callback succeeds and emits window_closed.
    assert_eq!(backed.remove_window("w-1").await, Ok(()));
    assert_eq!(backed.window_meta("w-1").await, Err(ErrorCode::NotFound));
    assert!(backed.events(SysDomain::Win).byte_len() > events_before);

    // 2. Headless mode (no command consumer) removes the window immediately.
    let headless = AlanCompBackend::new(AlanCompConfig::default());
    headless
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless output: {e:?}"));
    headless
        .add_window(sample_win("w-1"))
        .await
        .unwrap_or_else(|e| panic!("add headless w-1: {e:?}"));
    assert_eq!(
        headless
            .win_ctl(WinControlCommand::Close {
                window_id: "w-1".into()
            })
            .await,
        Ok(())
    );
    assert_eq!(headless.window_meta("w-1").await, Err(ErrorCode::NotFound));
}
