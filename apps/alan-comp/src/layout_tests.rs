use alan_ap::ErrorCode;
use alan_sysfs::PrivacyShieldMode;

use super::*;
use crate::config::LayoutConfig;

fn output(name: &str, x: i32, width: u32, height: u32, scale: f32) -> OutputConfig {
    OutputConfig {
        name: name.to_string(),
        width,
        height,
        refresh_mhz: 60_000,
        logical_x: x,
        logical_y: 0,
        scale,
        enabled: true,
        dpms_on: Some(true),
        brightness_percent: Some(80),
    }
}

fn win(id: &str, out: Option<&str>, width_ratio: Option<f32>) -> WindowInput {
    WindowInput {
        id: id.to_string(),
        app_id: format!("app.{id}"),
        title: format!("Title {id}"),
        pid: Some(1000),
        cgroup: None,
        alan_process: None,
        output: out.map(str::to_string),
        width_ratio,
        privacy_shield: PrivacyShieldMode::Normal,
    }
}

#[test]
fn deterministic_horizontal_strip_geometry_and_viewport_scrolling() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 10,
        focus_follows_mouse: false,
    });
    assert_eq!(
        engine.register_output(output("eDP-1", 0, 1020, 620, 1.0)),
        Ok(true)
    );
    // Usable width = 1020 - 2*10 = 1000; usable height = 620 - 2*10 = 600.
    // Default column width (0.5) = 500px.

    let m1 = engine
        .add_window(win("w-1", None, None))
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));
    assert_eq!(m1.column_index, Some(0));
    assert_eq!(
        m1.rect,
        WindowRect {
            x: 10,
            y: 10,
            width: 500,
            height: 600,
        }
    );

    let m2 = engine
        .add_window(win("w-2", None, None))
        .unwrap_or_else(|e| panic!("add w-2: {e:?}"));
    assert_eq!(m2.column_index, Some(1));
    // Column 1 starts at 10 + 500 + 10 = 520, right margin = 520 + 500 + 10 = 1030 > 1020 -> scroll_offset = 10.
    let strip = engine
        .output_strip("eDP-1")
        .unwrap_or_else(|| panic!("missing eDP-1"));
    assert_eq!(strip.scroll_offset, 10);
    assert_eq!(m2.rect.x, 510);
    assert_eq!(m2.rect.width, 500);

    // Adding a 3rd column pushes total width to 10 + 500 + 10 + 500 + 10 + 500 + 10 = 1540 -> scroll_offset = 520.
    let m3 = engine
        .add_window(win("w-3", None, None))
        .unwrap_or_else(|e| panic!("add w-3: {e:?}"));
    assert_eq!(m3.column_index, Some(2));
    assert_eq!(
        engine
            .output_strip("eDP-1")
            .unwrap_or_else(|| panic!("strip"))
            .scroll_offset,
        520
    );
    assert_eq!(m3.rect.x, 510);

    // Focus left twice brings focus back to w-1 and scrolls viewport cleanly back to 0.
    assert_eq!(engine.focus_column_delta(-1), Ok(Some("w-2".into())));
    assert_eq!(engine.focus_column_delta(-1), Ok(Some("w-1".into())));
    assert_eq!(engine.focused_window(), Some("w-1"));
    assert_eq!(
        engine
            .output_strip("eDP-1")
            .unwrap_or_else(|| panic!("strip"))
            .scroll_offset,
        0
    );
    assert_eq!(
        engine.window("w-1").unwrap_or_else(|| panic!("w-1")).rect.x,
        10
    );

    // scroll_to(w-3) brings w-3 into view WITHOUT shifting focus away from w-1.
    let scrolled = engine
        .scroll_to("w-3")
        .unwrap_or_else(|e| panic!("scroll_to: {e:?}"));
    assert_eq!(scrolled, 520);
    assert_eq!(engine.focused_window(), Some("w-1"));
    assert!(
        engine
            .window("w-1")
            .unwrap_or_else(|| panic!("w-1"))
            .focused
    );
    assert!(
        !engine
            .window("w-3")
            .unwrap_or_else(|| panic!("w-3"))
            .focused
    );
}

#[test]
fn move_resize_maximize_and_close_update_layout_and_focus() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 8,
        focus_follows_mouse: false,
    });
    engine
        .register_output(output("HEADLESS-1", 0, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register output: {e:?}"));

    engine
        .add_window(win("w-1", None, None))
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));
    engine
        .add_window(win("w-2", None, None))
        .unwrap_or_else(|e| panic!("add w-2: {e:?}"));
    engine
        .add_window(win("w-3", None, None))
        .unwrap_or_else(|e| panic!("add w-3: {e:?}"));

    // Move w-3 to column 0.
    assert_eq!(engine.move_column("w-3", 0), Ok(0));
    assert_eq!(
        engine
            .window("w-3")
            .unwrap_or_else(|| panic!("w-3"))
            .column_index,
        Some(0)
    );
    assert_eq!(
        engine
            .window("w-1")
            .unwrap_or_else(|| panic!("w-1"))
            .column_index,
        Some(1)
    );
    assert_eq!(
        engine
            .window("w-2")
            .unwrap_or_else(|| panic!("w-2"))
            .column_index,
        Some(2)
    );

    // Resize w-3 to 0.75 of usable width (1920 - 16 = 1904 -> 1428).
    assert_eq!(engine.resize_column("w-3", 0.75), Ok(()));
    assert_eq!(
        engine
            .window("w-3")
            .unwrap_or_else(|| panic!("w-3"))
            .rect
            .width,
        1428
    );

    // Invalid resize rejected.
    assert_eq!(
        engine.resize_column("w-3", 0.05),
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(engine.resize_column("w-3", 1.5), Err(ErrorCode::BadRequest));

    // Toggle maximize on -> full usable width (1904), off -> restores 1428.
    assert_eq!(engine.toggle_maximize("w-3"), Ok(true));
    assert_eq!(
        engine
            .window("w-3")
            .unwrap_or_else(|| panic!("w-3"))
            .rect
            .width,
        1904
    );
    assert_eq!(engine.toggle_maximize("w-3"), Ok(false));
    assert_eq!(
        engine
            .window("w-3")
            .unwrap_or_else(|| panic!("w-3"))
            .rect
            .width,
        1428
    );

    // Closing focused w-3 shifts focus cleanly to adjacent column w-1 (now index 0).
    let next = engine
        .remove_window("w-3")
        .unwrap_or_else(|e| panic!("remove w-3: {e:?}"));
    assert_eq!(next.as_deref(), Some("w-1"));
    assert_eq!(engine.focused_window(), Some("w-1"));
    assert_eq!(
        engine
            .window("w-1")
            .unwrap_or_else(|| panic!("w-1"))
            .column_index,
        Some(0)
    );
}

#[test]
fn multi_output_logical_origins_scale_and_output_removal_migration() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 10,
        focus_follows_mouse: false,
    });
    engine
        .register_output(output("eDP-1", 0, 2880, 1800, 2.0))
        .unwrap_or_else(|e| panic!("register eDP-1: {e:?}"));
    engine
        .register_output(output("DP-1", 1440, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register DP-1: {e:?}"));

    // eDP-1 logical size is 1440x900 -> usable 1420x880 -> 0.5 width = 710.
    let w1 = engine
        .add_window(win("w-edp", Some("eDP-1"), None))
        .unwrap_or_else(|e| panic!("add w-edp: {e:?}"));
    assert_eq!(
        w1.rect,
        WindowRect {
            x: 10,
            y: 10,
            width: 710,
            height: 880,
        }
    );
    // Add a second wide column on eDP-1 so migrating a focused window onto eDP-1 must scroll.
    engine
        .add_window(win("w-edp-2", Some("eDP-1"), Some(0.6)))
        .unwrap_or_else(|e| panic!("add w-edp-2: {e:?}"));

    // DP-1 starts at logical_x = 1440 -> x = 1440 + 10 = 1450; w-dp becomes globally focused.
    let w2 = engine
        .add_window(win("w-dp", Some("DP-1"), None))
        .unwrap_or_else(|e| panic!("add w-dp: {e:?}"));
    assert_eq!(w2.rect.x, 1450);
    assert_eq!(w2.rect.width, 950);

    // Removing DP-1 migrates focused w-dp onto eDP-1, updates eDP-1 focused_window, and scrolls
    // the viewport so w-dp is visible within eDP-1's [0, 1440] logical bounds.
    let migrated = engine
        .remove_output("DP-1")
        .unwrap_or_else(|e| panic!("remove DP-1: {e:?}"));
    assert_eq!(migrated, vec!["w-dp"]);
    let moved = engine.window("w-dp").unwrap_or_else(|| panic!("w-dp"));
    assert_eq!(moved.output.as_deref(), Some("eDP-1"));
    assert_eq!(moved.column_index, Some(2));
    assert_eq!(moved.rect.width, 710);
    assert!(moved.rect.x >= 0);
    assert!(moved.rect.x + moved.rect.width as i32 <= 1440);
    let edp_strip = engine
        .output_strip("eDP-1")
        .unwrap_or_else(|| panic!("eDP-1 strip"));
    assert_eq!(edp_strip.focused_window.as_deref(), Some("w-dp"));
    assert!(edp_strip.scroll_offset > 0);
}

#[test]
fn privacy_shield_password_input_cannot_be_downgraded_by_shell_ctl() {
    let mut engine = LayoutEngine::new(LayoutConfig::default());
    engine
        .register_output(output("HEADLESS-1", 0, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register output: {e:?}"));
    engine
        .add_window(win("w-1", None, None))
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));

    assert_eq!(
        engine.set_privacy_shield("w-1", PrivacyShieldMode::Sensitive),
        Ok(())
    );
    // Direct callers cannot forge PasswordInput via shell privacy ctl.
    assert_eq!(
        engine.set_privacy_shield("w-1", PrivacyShieldMode::PasswordInput),
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        engine.set_compositor_password_input("w-1", true),
        Ok(PrivacyShieldMode::PasswordInput)
    );
    assert_eq!(
        engine.set_privacy_shield("w-1", PrivacyShieldMode::Normal),
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        engine.set_privacy_shield("w-1", PrivacyShieldMode::Sensitive),
        Err(ErrorCode::NoAccess)
    );

    // Only compositor attestation can clear PasswordInput, restoring prior explicit Sensitive posture.
    assert_eq!(
        engine.set_compositor_password_input("w-1", false),
        Ok(PrivacyShieldMode::Sensitive)
    );
    assert_eq!(
        engine
            .window("w-1")
            .unwrap_or_else(|| panic!("w-1"))
            .privacy_shield,
        PrivacyShieldMode::Sensitive
    );

    // A Normal window entering and leaving PasswordInput restores Normal.
    engine
        .add_window(win("w-2", None, None))
        .unwrap_or_else(|e| panic!("add w-2: {e:?}"));
    assert_eq!(
        engine.set_compositor_password_input("w-2", true),
        Ok(PrivacyShieldMode::PasswordInput)
    );
    assert_eq!(
        engine.set_compositor_password_input("w-2", false),
        Ok(PrivacyShieldMode::Normal)
    );
}

#[test]
fn sole_output_removal_retains_columns_and_reattaches_on_reconnect() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 8,
        focus_follows_mouse: false,
    });
    engine
        .register_output(output("DP-1", 0, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register DP-1: {e:?}"));
    engine
        .add_window(win("w-1", None, Some(0.4)))
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));
    engine
        .add_window(win("w-2", None, Some(0.6)))
        .unwrap_or_else(|e| panic!("add w-2: {e:?}"));
    engine
        .add_window(win("w-3", None, Some(0.5)))
        .unwrap_or_else(|e| panic!("add w-3: {e:?}"));
    assert_eq!(engine.focused_window(), Some("w-3"));

    // Disconnect the sole output: windows detach cleanly and preserve their columns.
    let detached = engine
        .remove_output("DP-1")
        .unwrap_or_else(|e| panic!("remove DP-1: {e:?}"));
    assert_eq!(detached, vec!["w-1", "w-2", "w-3"]);
    assert_eq!(engine.detached_window_ids(), vec!["w-1", "w-2", "w-3"]);
    assert_eq!(
        engine.window("w-3").unwrap_or_else(|| panic!("w-3")).output,
        None
    );

    // Closing a detached window while headless prunes it cleanly.
    assert!(engine.remove_window("w-2").is_ok());
    assert_eq!(engine.detached_window_ids(), vec!["w-1", "w-3"]);

    // Reconnecting an output reattaches remaining columns with preserved widths, focus, and layout.
    assert_eq!(
        engine.register_output(output("DP-2", 0, 1920, 1080, 1.0)),
        Ok(true)
    );
    assert!(engine.detached_window_ids().is_empty());
    let w1 = engine.window("w-1").unwrap_or_else(|| panic!("w-1"));
    let w3 = engine.window("w-3").unwrap_or_else(|| panic!("w-3"));
    assert_eq!(w1.output.as_deref(), Some("DP-2"));
    assert_eq!(w1.column_index, Some(0));
    assert_eq!(w3.output.as_deref(), Some("DP-2"));
    assert_eq!(w3.column_index, Some(1));
    assert!(w3.focused);
    assert!(w3.rect.width > 0);
    assert!(w3.rect.x >= 0 && w3.rect.x + w3.rect.width as i32 <= 1920);
    assert_eq!(engine.resize_column("w-3", 0.75), Ok(()));
}

#[test]
fn output_scale_and_mode_changes_keep_focused_column_visible() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 8,
        focus_follows_mouse: false,
    });
    engine
        .register_output(output("DP-1", 0, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register DP-1: {e:?}"));
    for id in ["w-1", "w-2", "w-3", "w-4"] {
        engine
            .add_window(win(id, None, None))
            .unwrap_or_else(|e| panic!("add {id}: {e:?}"));
    }
    assert_eq!(engine.focused_window(), Some("w-4"));

    // Halving scale (1.0 -> 0.5) expands logical viewport to 3840x2160 and doubles column widths;
    // focused w-4 must remain inside [0, 3840].
    engine
        .update_output("DP-1", |strip| {
            strip.output.scale = 0.5;
            Ok(())
        })
        .unwrap_or_else(|e| panic!("scale 0.5: {e:?}"));
    let w4_scaled = engine.window("w-4").unwrap_or_else(|| panic!("w-4"));
    assert!(
        w4_scaled.rect.x >= 0 && w4_scaled.rect.x + w4_scaled.rect.width as i32 <= 3840,
        "w-4 escaped viewport after scale 1.0 -> 0.5: {:?}",
        w4_scaled.rect
    );

    // Re-registering the output with a narrower mode (1280x720@1.0) also keeps w-4 visible.
    assert_eq!(
        engine.register_output(output("DP-1", 0, 1280, 720, 1.0)),
        Ok(false)
    );
    let w4_narrow = engine.window("w-4").unwrap_or_else(|| panic!("w-4"));
    assert!(
        w4_narrow.rect.x >= 0 && w4_narrow.rect.x + w4_narrow.rect.width as i32 <= 1280,
        "w-4 escaped viewport after mode shrink: {:?}",
        w4_narrow.rect
    );
}

#[test]
fn removing_earlier_non_focused_window_keeps_focused_column_visible() {
    let mut engine = LayoutEngine::new(LayoutConfig {
        default_column_width: 0.5,
        gap_px: 8,
        focus_follows_mouse: false,
    });
    engine
        .register_output(output("DP-1", 0, 1920, 1080, 1.0))
        .unwrap_or_else(|e| panic!("register DP-1: {e:?}"));
    for id in ["w-1", "w-2", "w-3", "w-4", "w-5", "w-6"] {
        engine
            .add_window(win(id, None, None))
            .unwrap_or_else(|e| panic!("add {id}: {e:?}"));
    }
    assert_eq!(engine.focus_window("w-4"), Ok(()));
    assert_eq!(engine.focused_window(), Some("w-4"));

    // Remove the 1st (non-focused) window to the left of w-4; w-4 must stay focused and visible.
    let next_focus = engine
        .remove_window("w-1")
        .unwrap_or_else(|e| panic!("remove w-1: {e:?}"));
    assert_eq!(next_focus.as_deref(), Some("w-4"));
    let w4 = engine.window("w-4").unwrap_or_else(|| panic!("w-4"));
    assert!(w4.focused);
    assert!(
        w4.rect.x >= 0 && w4.rect.x + w4.rect.width as i32 <= 1920,
        "w-4 escaped viewport after removing w-1: {:?}",
        w4.rect
    );
}
