//! iOS mascot wiring for `alan-ios` sharing the canonical S2 pixel core from
//! `apps/alan-gui/src/mascot_core.rs` (mirroring `theme.rs`'s shared desktop
//! wordmark asset).
//!
//! View builders stay pure and safe to invoke outside an `nsh` engine (such as
//! synchronous HIG layout tests), while `AlanIosApp` drives a single shared
//! `75ms` clock that automatically pauses when idle or when iOS Reduce Motion
//! is active.

#[path = "../../alan-gui/src/mascot_core.rs"]
mod core;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use nsh_core::element::cleanup;
use nsh_core::prelude::*;

use crate::ap_model::{WorkstreamActivity, WorkstreamSummary};
use crate::remote_client::TransportState;
use crate::theme::ThemePalette;

pub use self::core::{
    FRAME_COUNT, Frame, HeroSurface, MascotMood, SPRITE_HEIGHT, SPRITE_WIDTH, TICK_MS,
    frame_for_tick, hero_image, silhouette_image,
};

static LAST_TICK: AtomicU64 = AtomicU64::new(0);
static HERO_EPOCH: AtomicU64 = AtomicU64::new(0);
static HERO_BOOP_UNTIL: AtomicU64 = AtomicU64::new(0);
static REDUCED_MOTION_CACHED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TICK_SIGNAL: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
}

/// Maps a remote [`WorkstreamSummary`] onto the S2 mascot mood with two-gear shifting.
///
/// Shifts up from Gear 1 (`RunGear1`) to Gear 2 (`TurboGallop`) when multiple
/// workstreams are running concurrently or when a workstream is streaming a
/// high-throughput output burst.
pub fn mood_for_workstream(ws: &WorkstreamSummary, total_running: usize) -> MascotMood {
    if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
        MascotMood::NeedsYou
    } else if ws.activity == WorkstreamActivity::Running {
        if total_running >= 2 || ws.new_output_delta.len() >= 256 {
            MascotMood::TurboGallop
        } else {
            MascotMood::RunGear1
        }
    } else {
        MascotMood::Idle
    }
}

/// Maps a Workstream Detail screen's live state onto an optional active mascot mood.
pub fn mood_for_detail(
    ws: &WorkstreamSummary,
    has_blocking_yield: bool,
    transport: &TransportState,
    total_running: usize,
) -> Option<MascotMood> {
    match transport {
        TransportState::Offline { .. } | TransportState::Disconnected => {
            return Some(MascotMood::Error);
        }
        TransportState::Connecting => return Some(MascotMood::RunGear1),
        TransportState::Connected { .. } | TransportState::Suspended { .. } => {}
    }
    if has_blocking_yield || ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused
    {
        return Some(MascotMood::NeedsYou);
    }
    if ws.activity == WorkstreamActivity::Running {
        return Some(mood_for_workstream(ws, total_running));
    }
    None
}

/// Adaptive Light/Dark iOS semantic tint for monochrome status silhouettes.
pub fn silhouette_tint(mood: MascotMood) -> AdaptiveColor {
    match mood {
        MascotMood::TurboGallop => ThemePalette::ACCENT_BLUE,
        MascotMood::RunGear1 | MascotMood::Done => ThemePalette::STATUS_LIVE,
        MascotMood::NeedsYou => ThemePalette::STATUS_AMBER,
        MascotMood::Error => ThemePalette::STATUS_DANGER,
        MascotMood::Thinking | MascotMood::Typing => ThemePalette::TEXT_PRIMARY,
        MascotMood::Idle | MascotMood::Chill => ThemePalette::TEXT_SECONDARY,
    }
}

/// Installs the single shared iOS mascot animation clock inside `AlanIosApp`.
///
/// The interval runs only while `should_animate()` is true and iOS Reduce Motion is off.
pub fn install_clock(should_animate: impl Fn() -> bool + 'static) {
    let tick = signal(0u64);
    TICK_SIGNAL.with(|slot| *slot.borrow_mut() = Some(tick));
    let running_task: Stored<Option<Spawned<()>>> = stored(None);

    effect(move || {
        let reduced = reduce_motion();
        REDUCED_MOTION_CACHED.store(reduced, Ordering::Relaxed);
        let active = !reduced && should_animate();
        if active {
            if running_task.with(|t| t.is_none()) {
                let task = set_interval(Duration::from_millis(TICK_MS), move || {
                    let next = LAST_TICK.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                    let _ = tick.try_set(next);
                });
                running_task.replace(Some(task));
            }
        } else if let Some(prev) = running_task.replace(None) {
            prev.cancel();
        }
    });
    cleanup(move || {
        if let Some(prev) = running_task.replace(None) {
            prev.cancel();
        }
        TICK_SIGNAL.with(|slot| *slot.borrow_mut() = None);
    });
}

fn current_tick() -> u64 {
    TICK_SIGNAL
        .with(|slot| slot.borrow().and_then(|sig| sig.try_get()))
        .unwrap_or_else(|| LAST_TICK.load(Ordering::Relaxed))
}

/// Interactive True-Pixel S2 hero view for iOS Home empty states and quiet Detail screens.
///
/// Tapping triggers a light haptic and a brief `DoneJump` celebration before
/// returning to the idle/chill cycle.
pub fn hero_view(size_pt: f32) -> View {
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .cursor_pointer()
        .on_press(|| {
            haptic(Haptic::Impact(HapticImpact::Light));
            let now = LAST_TICK.load(Ordering::Relaxed);
            HERO_BOOP_UNTIL.store(now.saturating_add(10), Ordering::Relaxed);
            HERO_EPOCH.store(now.saturating_add(10), Ordering::Relaxed);
        })
        .child(
            image(move || {
                let reduced = REDUCED_MOTION_CACHED.load(Ordering::Relaxed);
                let now = current_tick();
                let boop_until = HERO_BOOP_UNTIL.load(Ordering::Relaxed);
                let frame = if !reduced && now < boop_until {
                    Frame::DoneJump
                } else {
                    let elapsed = now.saturating_sub(HERO_EPOCH.load(Ordering::Relaxed));
                    frame_for_tick(MascotMood::Idle, elapsed, reduced)
                };
                hero_image(frame, HeroSurface::Paper)
            })
            .w_full()
            .h_full(),
        )
}

/// Compact adaptive-color monochrome pixel silhouette for workstream rows and detail status.
pub fn silhouette_view(mood: MascotMood, size_pt: f32) -> View {
    view().w(px(size_pt)).h(px(size_pt)).flex_shrink_0().child(
        image(move || {
            let reduced = REDUCED_MOTION_CACHED.load(Ordering::Relaxed);
            let frame = frame_for_tick(mood, current_tick(), reduced);
            silhouette_image(frame)
        })
        .w_full()
        .h_full()
        .tint_color(silhouette_tint(mood)),
    )
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture construction"
)]
mod tests {
    use super::*;

    fn sample_ws(activity: WorkstreamActivity, pending_yields: usize) -> WorkstreamSummary {
        WorkstreamSummary {
            pid: 42,
            agent_path: "/agent/42".to_string(),
            title: "alan · mascot".to_string(),
            is_personal: false,
            activity,
            delegation: None,
            pending_yield_count: pending_yields,
            new_output_delta: String::new(),
            stream_offset: 0,
        }
    }

    #[test]
    fn pure_views_construct_outside_nsh_engine_and_moods_auto_shift() {
        let _h = hero_view(112.0);
        let _s = silhouette_view(MascotMood::TurboGallop, 20.0);

        let single_running = sample_ws(WorkstreamActivity::Running, 0);
        assert_eq!(
            mood_for_workstream(&single_running, 1),
            MascotMood::RunGear1
        );
        assert_eq!(
            mood_for_workstream(&single_running, 2),
            MascotMood::TurboGallop
        );

        let mut burst = single_running.clone();
        burst.new_output_delta = "x".repeat(300);
        assert_eq!(mood_for_workstream(&burst, 1), MascotMood::TurboGallop);

        let needs_you = sample_ws(WorkstreamActivity::Paused, 1);
        assert_eq!(mood_for_workstream(&needs_you, 3), MascotMood::NeedsYou);

        let connected = TransportState::Connected {
            transport_path: "direct-quic".to_string(),
        };
        assert_eq!(
            mood_for_detail(&single_running, false, &connected, 1),
            Some(MascotMood::RunGear1)
        );
        assert_eq!(
            mood_for_detail(&single_running, false, &connected, 2),
            Some(MascotMood::TurboGallop)
        );
        assert_eq!(
            mood_for_detail(&single_running, true, &connected, 2),
            Some(MascotMood::NeedsYou)
        );
        assert_eq!(
            mood_for_detail(
                &single_running,
                false,
                &TransportState::Offline {
                    reason: "lost".into()
                },
                1
            ),
            Some(MascotMood::Error)
        );
    }
}
