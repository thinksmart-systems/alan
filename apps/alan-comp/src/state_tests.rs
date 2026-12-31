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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_mutations_preserve_strict_state_to_command_linearization() {
    use std::sync::Arc;

    const ITERS: usize = 64;
    let (backend, mut rx) =
        AlanCompBackend::with_command_channel(AlanCompConfig::default(), ITERS * 4);
    let backend = Arc::new(backend);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));

    let mut tasks = Vec::with_capacity(ITERS * 2);
    for i in 0..ITERS {
        let clip_backend = Arc::clone(&backend);
        tasks.push(tokio::spawn(async move {
            clip_backend
                .clipboard_ctl(ClipboardControlCommand::SetText(format!("clip-{i}")))
                .await
                .unwrap_or_else(|e| panic!("clipboard set {i}: {e:?}"));
        }));

        let disp_backend = Arc::clone(&backend);
        let pct = (i % 101) as u8;
        tasks.push(tokio::spawn(async move {
            disp_backend
                .display_ctl(DisplayControlCommand::SetBrightness {
                    output: DEFAULT_HEADLESS_OUTPUT.into(),
                    percent: pct,
                })
                .await
                .unwrap_or_else(|e| panic!("brightness {pct}: {e:?}"));
        }));
    }

    for task in tasks {
        task.await.unwrap_or_else(|e| panic!("join worker: {e}"));
    }

    let mut last_clip: Option<String> = None;
    let mut last_brightness: Option<u8> = None;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            CompositorCommand::ClipboardSetText { text } => last_clip = Some(text),
            CompositorCommand::SetBrightness { percent, .. } => last_brightness = Some(percent),
            _ => {}
        }
    }

    let final_clip = backend
        .clipboard_text()
        .await
        .unwrap_or_else(|e| panic!("read final clipboard: {e:?}"));
    let final_brightness = backend
        .display_output(DEFAULT_HEADLESS_OUTPUT)
        .await
        .unwrap_or_else(|e| panic!("read final output: {e:?}"))
        .brightness_percent;
    assert_eq!(last_clip, final_clip);
    assert_eq!(last_brightness, final_brightness);
}

#[tokio::test]
async fn non_geometry_display_updates_preserve_explicit_scroll_viewport_and_win_gen() {
    let backend = AlanCompBackend::new(AlanCompConfig::default());
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));

    for id in ["w-1", "w-2", "w-3", "w-4"] {
        backend
            .add_window(WindowInput {
                id: id.into(),
                app_id: format!("app.{id}"),
                title: format!("Window {id}"),
                pid: Some(300),
                cgroup: None,
                alan_process: None,
                output: None,
                width_ratio: None,
                privacy_shield: PrivacyShieldMode::Normal,
            })
            .await
            .unwrap_or_else(|e| panic!("add {id}: {e:?}"));
    }

    // Focus stays on w-4, while explicit scroll-to brings w-1 to the left edge (offset 0).
    backend
        .win_ctl(WinControlCommand::ScrollTo {
            window_id: "w-1".into(),
        })
        .await
        .unwrap_or_else(|e| panic!("scroll-to w-1: {e:?}"));
    let scroll_before = backend.output_scroll_offset(DEFAULT_HEADLESS_OUTPUT).await;
    assert_eq!(scroll_before, Some(0));
    let w1_before = backend
        .window_meta("w-1")
        .await
        .unwrap_or_else(|e| panic!("w-1 before: {e:?}"));
    let win_gen_before = backend
        .win_status()
        .await
        .unwrap_or_else(|e| panic!("win status before: {e:?}"))
        .generation;

    // Brightness, DPMS, and refresh-rate-only mode changes must NOT snap the viewport or bump win_gen.
    backend
        .display_ctl(DisplayControlCommand::SetBrightness {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            percent: 50,
        })
        .await
        .unwrap_or_else(|e| panic!("set brightness: {e:?}"));
    backend
        .display_ctl(DisplayControlCommand::Dpms {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            on: false,
        })
        .await
        .unwrap_or_else(|e| panic!("set dpms: {e:?}"));
    backend
        .display_ctl(DisplayControlCommand::SetMode {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            mode: "1920x1080@120Hz".into(),
        })
        .await
        .unwrap_or_else(|e| panic!("refresh-only mode: {e:?}"));

    assert_eq!(
        backend.output_scroll_offset(DEFAULT_HEADLESS_OUTPUT).await,
        scroll_before
    );
    assert_eq!(
        backend
            .window_meta("w-1")
            .await
            .unwrap_or_else(|e| panic!("w-1 after: {e:?}"))
            .rect,
        w1_before.rect
    );
    assert_eq!(
        backend
            .win_status()
            .await
            .unwrap_or_else(|e| panic!("win status after: {e:?}"))
            .generation,
        win_gen_before
    );
}

#[tokio::test]
async fn output_geometry_changes_bump_win_gen_and_emit_layout_changed_events() {
    let backend = AlanCompBackend::new(AlanCompConfig::default());
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));
    backend
        .add_window(WindowInput {
            id: "w-1".into(),
            app_id: "app.one".into(),
            title: "One".into(),
            pid: Some(400),
            cgroup: None,
            alan_process: None,
            output: None,
            width_ratio: None,
            privacy_shield: PrivacyShieldMode::Normal,
        })
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));

    let win_log = backend.events(SysDomain::Win);
    let mut ev_offset = win_log.byte_len();
    let mut win_gen = backend
        .win_status()
        .await
        .unwrap_or_else(|e| panic!("win status: {e:?}"))
        .generation;

    // 1. Non-geometry register_output update (refresh/brightness only) leaves win_gen & events untouched.
    backend
        .register_output(OutputConfig {
            name: DEFAULT_HEADLESS_OUTPUT.into(),
            width: DEFAULT_HEADLESS_WIDTH,
            height: DEFAULT_HEADLESS_HEIGHT,
            refresh_mhz: 120_000,
            logical_x: 0,
            logical_y: 0,
            scale: 1.0,
            enabled: true,
            dpms_on: Some(true),
            brightness_percent: Some(40),
        })
        .await
        .unwrap_or_else(|e| panic!("non-geometry register_output: {e:?}"));
    assert_eq!(
        backend
            .win_status()
            .await
            .unwrap_or_else(|e| panic!("win status: {e:?}"))
            .generation,
        win_gen
    );
    assert_eq!(win_log.byte_len(), ev_offset);

    // 2. Geometry-changing register_output update bumps win_gen and emits layout_changed.
    backend
        .register_output(OutputConfig {
            name: DEFAULT_HEADLESS_OUTPUT.into(),
            width: 2560,
            height: 1440,
            refresh_mhz: 120_000,
            logical_x: 100,
            logical_y: 0,
            scale: 1.0,
            enabled: true,
            dpms_on: Some(true),
            brightness_percent: Some(40),
        })
        .await
        .unwrap_or_else(|e| panic!("geometry register_output: {e:?}"));
    let next_gen = backend
        .win_status()
        .await
        .unwrap_or_else(|e| panic!("win status: {e:?}"))
        .generation;
    assert_eq!(next_gen, win_gen + 1);
    win_gen = next_gen;
    let chunk = win_log.stream().read(ev_offset, 4096).await;
    let text = String::from_utf8(chunk.clone()).unwrap_or_else(|e| panic!("utf8: {e}"));
    assert!(text.contains("\"kind\":\"layout_changed\""), "{text}");
    assert!(text.contains("\"window_id\":\"w-1\""), "{text}");
    ev_offset = ev_offset.saturating_add(chunk.len() as u64);

    // 3. display_ctl(SetScale) and display_ctl(SetMode) also bump win_gen and emit layout_changed.
    backend
        .display_ctl(DisplayControlCommand::SetScale {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            scale: 2.0,
        })
        .await
        .unwrap_or_else(|e| panic!("set scale: {e:?}"));
    let next_gen = backend
        .win_status()
        .await
        .unwrap_or_else(|e| panic!("win status: {e:?}"))
        .generation;
    assert_eq!(next_gen, win_gen + 1);
    win_gen = next_gen;
    let chunk = win_log.stream().read(ev_offset, 4096).await;
    let text = String::from_utf8(chunk.clone()).unwrap_or_else(|e| panic!("utf8: {e}"));
    assert!(text.contains("\"kind\":\"layout_changed\""), "{text}");
    ev_offset = ev_offset.saturating_add(chunk.len() as u64);

    backend
        .display_ctl(DisplayControlCommand::SetMode {
            output: DEFAULT_HEADLESS_OUTPUT.into(),
            mode: "1920x1080@60Hz".into(),
        })
        .await
        .unwrap_or_else(|e| panic!("set mode: {e:?}"));
    let next_gen = backend
        .win_status()
        .await
        .unwrap_or_else(|e| panic!("win status: {e:?}"))
        .generation;
    assert_eq!(next_gen, win_gen + 1);
    let chunk = win_log.stream().read(ev_offset, 4096).await;
    let text = String::from_utf8(chunk).unwrap_or_else(|e| panic!("utf8: {e}"));
    assert!(text.contains("\"kind\":\"layout_changed\""), "{text}");
}
