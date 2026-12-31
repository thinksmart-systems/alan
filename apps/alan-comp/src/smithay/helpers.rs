//! Pure geometry, hit-testing, key-translation, and surface-tree helpers for [`super::state::SmithayCompState`].
//!
//! Kept in a sibling module to keep `smithay/state.rs` well below the 1,000-line file cap.

#![cfg(target_os = "linux")]

use alan_sysfs::WindowRect;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::desktop::WindowSurfaceType;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::input::keyboard::{Keysym, ModifiersState, keysyms};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    SurfaceAttributes, TraversalAction, get_parent, with_states, with_surface_tree_downward,
};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::config::{KeyCombo, KeyModifiers};

/// Hit-test a surface tree (including subsurfaces and input regions) at `location`.
pub(crate) fn hit_test_surface_tree(
    surface: &WlSurface,
    location: Point<f64, Logical>,
    rect: WindowRect,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    under_from_surface_tree(surface, location, (rect.x, rect.y), WindowSurfaceType::ALL)
        .map(|(hit, hit_loc)| (hit, (f64::from(hit_loc.x), f64::from(hit_loc.y)).into()))
}

/// Walk subsurface parent pointers to recover the owning root `wl_surface`.
pub(crate) fn root_surface_of(surface: &WlSurface) -> WlSurface {
    let mut current = surface.clone();
    while let Some(parent) = get_parent(&current) {
        current = parent;
    }
    current
}

/// Resolve 1D logical `(position, size)` for a `wlr-layer-shell-v1` surface along one axis.
#[allow(
    clippy::too_many_arguments,
    reason = "1D layer-shell axis layout takes origin, extent, anchors, margins, and requested/configured sizes"
)]
pub(crate) fn resolve_layer_axis(
    origin: i32,
    extent: i32,
    anchor_start: bool,
    anchor_end: bool,
    margin_start: i32,
    margin_end: i32,
    requested: i32,
    configured: Option<i32>,
) -> (i32, u32) {
    let stretched = extent
        .saturating_sub(margin_start)
        .saturating_sub(margin_end)
        .max(1);
    let size = if requested > 0 {
        requested
    } else if anchor_start && anchor_end {
        stretched
    } else if let Some(cfg) = configured
        && cfg > 0
    {
        cfg
    } else {
        stretched
    };

    let pos = match (anchor_start, anchor_end) {
        (true, true) | (true, false) => origin.saturating_add(margin_start),
        (false, true) => origin
            .saturating_add(extent)
            .saturating_sub(size)
            .saturating_sub(margin_end),
        (false, false) => origin.saturating_add(extent.saturating_sub(size) / 2),
    };
    (pos, size.max(1) as u32)
}

/// Return `true` if `surface` currently has a committed buffer attached.
pub(crate) fn surface_has_buffer(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|mutex| mutex.lock().ok())
            .is_some_and(|data| data.buffer().is_some())
    })
}

/// Read `(app_id, title)` from an `xdg_toplevel` surface's committed role attributes.
pub(crate) fn read_toplevel_identity(surface: &WlSurface) -> (Option<String>, Option<String>) {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|mutex| mutex.lock().ok())
            .map(|data| (data.app_id.clone(), data.title.clone()))
            .unwrap_or((None, None))
    })
}

/// Drain and complete all pending Wayland frame callbacks across a surface tree.
pub(crate) fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

/// Detect Linux VT switch chords (`XF86_Switch_VT_1..12` or `Ctrl+Alt+F1..F12`).
pub(crate) fn vt_switch_target(modifiers: &ModifiersState, sym: Keysym) -> Option<i32> {
    let raw = sym.raw();
    if (0x1008_fe01..=0x1008_fe0c).contains(&raw) {
        return Some((raw - 0x1008_fe00) as i32);
    }
    if modifiers.ctrl && modifiers.alt && (0xffbe..=0xffc9).contains(&raw) {
        return Some((raw - 0xffbd) as i32);
    }
    None
}

/// Translate a Smithay `(ModifiersState, Keysym)` pair into an AlanOS [`KeyCombo`].
pub(crate) fn key_combo_from_smithay(modifiers: &ModifiersState, sym: Keysym) -> Option<KeyCombo> {
    let key: &'static str = match sym.raw() {
        keysyms::KEY_Return => "Return",
        keysyms::KEY_Escape => "Escape",
        keysyms::KEY_q | keysyms::KEY_Q => "Q",
        keysyms::KEY_h | keysyms::KEY_H => "H",
        keysyms::KEY_l | keysyms::KEY_L => "L",
        keysyms::KEY_f | keysyms::KEY_F => "F",
        _ => return None,
    };
    Some(KeyCombo {
        modifiers: KeyModifiers {
            super_key: modifiers.logo,
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
        },
        key,
    })
}
