//! iOS mascot wiring for `alan-ios` sharing the canonical S2 pixel core from
//! `apps/alan-gui/src/mascot_core.rs` (mirroring `theme.rs`'s shared desktop
//! wordmark asset).
//!
//! View builders stay pure and safe to invoke outside an `nsh` engine (such as
//! synchronous HIG layout tests), while `AlanIosApp` drives a single shared
//! `75ms` clock via a boolean edge `computed` memo that pauses whenever no
//! animated mascot is visible or iOS Reduce Motion is active.

#[path = "../../alan-gui/src/mascot_core.rs"]
mod core;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nsh_core::element::cleanup;
use nsh_core::prelude::*;

use crate::ap_model::{WorkstreamActivity, WorkstreamSummary};
use crate::controller::MobileRoute;
use crate::remote_client::TransportState;
use crate::theme::ThemePalette;
use crate::views::MobileUiState;

pub use self::core::{
    FRAME_COUNT, Frame, HeroSurface, MascotMood, SPRITE_HEIGHT, SPRITE_WIDTH, TICK_MS,
    frame_for_tick, hero_image, silhouette_image,
};

static LAST_TICK: AtomicU64 = AtomicU64::new(0);
static HERO_EPOCH: AtomicU64 = AtomicU64::new(0);
static HERO_BOOP_UNTIL: AtomicU64 = AtomicU64::new(0);
static HERO_BOOP_REV: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TICK_SIGNAL: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
    static BOOP_REV: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
}

/// Maps a remote [`WorkstreamSummary`] onto the S2 mascot mood with two-gear shifting.
///
/// Shifts up from Gear 1 (`RunGear1`) to Gear 2 (`TurboGallop`) when multiple
/// workstreams are running concurrently or when a workstream is streaming a
/// high-throughput output burst.
pub fn mood_for_workstream(ws: &WorkstreamSummary, total_running: usize) -> MascotMood {
    if ws.pending_yield_count > 0 {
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

/// Maps a Workstream Detail screen's live state onto its active mascot mood and
/// matching concise status copy.
pub fn detail_status(
    ws: &WorkstreamSummary,
    has_blocking_yield: bool,
    transport: &TransportState,
    total_running: usize,
) -> Option<(MascotMood, &'static str)> {
    match transport {
        TransportState::Offline { .. } | TransportState::Disconnected => {
            return Some((MascotMood::Error, "Host offline"));
        }
        TransportState::Connecting => return Some((MascotMood::RunGear1, "Connecting…")),
        TransportState::Suspended { .. } => return Some((MascotMood::Error, "Disconnected")),
        TransportState::Connected { .. } => {}
    }
    if has_blocking_yield || ws.pending_yield_count > 0 {
        return Some((MascotMood::NeedsYou, "Waiting for your decision"));
    }
    if ws.activity == WorkstreamActivity::Paused {
        return Some((MascotMood::Idle, "Paused"));
    }
    if ws.no_model {
        return None;
    }
    if ws.activity == WorkstreamActivity::Running {
        let mood = mood_for_workstream(ws, total_running);
        let label = if mood == MascotMood::TurboGallop {
            "Running at full speed…"
        } else {
            "Working…"
        };
        return Some((mood, label));
    }
    None
}

/// Returns whether the currently visible mobile route renders at least one
/// animated mascot (True-Pixel hero or active multi-frame silhouette).
pub fn should_animate_state(state: &MobileUiState) -> bool {
    match &state.route {
        MobileRoute::Home => {
            state.home_has_no_rows()
                || state.snapshot.workstreams.iter().any(|w| {
                    w.pending_yield_count == 0 && w.activity == WorkstreamActivity::Running
                })
        }
        MobileRoute::WorkstreamDetail { agent_path } => {
            let running_total = state
                .snapshot
                .workstreams
                .iter()
                .filter(|w| w.pending_yield_count == 0 && w.activity == WorkstreamActivity::Running)
                .count();
            let ws = state
                .snapshot
                .workstreams
                .iter()
                .find(|w| w.agent_path == *agent_path);
            let has_blocking_yield = state
                .snapshot
                .yields
                .iter()
                .any(|y| y.agent_path == *agent_path);
            let empty_tape = state
                .tape_by_agent
                .get(agent_path)
                .is_none_or(Vec::is_empty);
            let active_status = ws
                .and_then(|w| {
                    detail_status(w, has_blocking_yield, &state.transport_state, running_total)
                })
                .or(match &state.transport_state {
                    TransportState::Offline { .. } | TransportState::Disconnected => {
                        Some((MascotMood::Error, "Host offline"))
                    }
                    TransportState::Connecting => Some((MascotMood::RunGear1, "Connecting…")),
                    _ => None,
                });
            match active_status {
                Some((mood, _)) => mood.is_animated(),
                None => empty_tape,
            }
        }
    }
}

/// Identifies the currently visible empty hero surface so navigating to a fresh
/// empty Home or empty Detail screen resets the hero idle rhythm back to `Idle1`.
pub fn hero_screen_key(state: &MobileUiState) -> Option<String> {
    match &state.route {
        MobileRoute::Home => state.home_has_no_rows().then_some(String::new()),
        MobileRoute::WorkstreamDetail { agent_path } => state
            .tape_by_agent
            .get(agent_path)
            .is_none_or(Vec::is_empty)
            .then(|| agent_path.clone()),
    }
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

/// Resets the hero idle rhythm back to `Idle1` (used when entering an empty hero screen).
pub fn reset_hero_idle() {
    let now = LAST_TICK.load(Ordering::Relaxed);
    HERO_EPOCH.store(now, Ordering::Relaxed);
    HERO_BOOP_UNTIL.store(0, Ordering::Relaxed);
    bump_boop_rev();
}

/// Installs the single shared iOS mascot animation clock inside `AlanIosApp`.
///
/// Tracks the boolean `!reduce_motion() && should_animate()` edge via a
/// `computed` memo so unrelated `ui_state` updates never cancel and freeze the
/// running interval, while NSH's effect owner cancels it cleanly when idle or
/// when iOS Reduce Motion turns on.
pub fn install_clock(should_animate: impl Fn() -> bool + 'static) {
    let tick = signal(LAST_TICK.load(Ordering::Relaxed));
    let boop_rev = signal(0u64);
    TICK_SIGNAL.with(|slot| *slot.borrow_mut() = Some(tick));
    BOOP_REV.with(|slot| *slot.borrow_mut() = Some(boop_rev));
    let should_run = computed(move || !reduce_motion() && should_animate());

    effect(move || {
        if should_run.get() {
            drop(set_interval(Duration::from_millis(TICK_MS), move || {
                let next = LAST_TICK.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                let _ = tick.try_set(next);
            }));
        }
    });
    cleanup(|| {
        TICK_SIGNAL.with(|slot| *slot.borrow_mut() = None);
        BOOP_REV.with(|slot| *slot.borrow_mut() = None);
    });
}

fn current_tick() -> u64 {
    TICK_SIGNAL
        .with(|slot| slot.borrow().and_then(|sig| sig.try_get()))
        .unwrap_or_else(|| LAST_TICK.load(Ordering::Relaxed))
}

fn read_boop_rev() {
    BOOP_REV.with(|slot| {
        if let Some(sig) = *slot.borrow() {
            let _ = sig.try_get();
        }
    });
}

fn bump_boop_rev() {
    let next = HERO_BOOP_REV
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    BOOP_REV.with(|slot| {
        if let Some(sig) = *slot.borrow() {
            untracked(|| {
                let _ = sig.try_set(next);
            });
        }
    });
}

/// Interactive True-Pixel S2 hero view for iOS Home empty states and quiet Detail screens.
///
/// Tapping triggers a light haptic and an immediate `DoneJump` celebration
/// (suppressed when iOS Reduce Motion is active) before returning to `Idle1`.
pub fn hero_view(size_pt: f32) -> View {
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .cursor_pointer()
        .on_press(|| {
            haptic(Haptic::Impact(HapticImpact::Light));
            if reduce_motion() {
                return;
            }
            let now = LAST_TICK.load(Ordering::Relaxed);
            HERO_BOOP_UNTIL.store(now.saturating_add(10), Ordering::Relaxed);
            HERO_EPOCH.store(now.saturating_add(10), Ordering::Relaxed);
            bump_boop_rev();
        })
        .child(
            image(move || {
                let reduced = reduce_motion();
                read_boop_rev();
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
///
/// Static moods (`Thinking`, `Typing`, `NeedsYou`, `Done`) render directly
/// without subscribing to the 13.3 Hz animation clock.
pub fn silhouette_view(mood: MascotMood, size_pt: f32) -> View {
    let img = if mood.is_animated() {
        image(move || {
            let frame = frame_for_tick(mood, current_tick(), reduce_motion());
            silhouette_image(frame)
        })
    } else {
        image(silhouette_image(mood.static_frame()))
    };
    view()
        .w(px(size_pt))
        .h(px(size_pt))
        .flex_shrink_0()
        .child(img.w_full().h_full().tint_color(silhouette_tint(mood)))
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
            title_source: crate::ap_model::TitleSource::StreamName,
            no_model: false,
            activity,
            external_progress: None,
            delegation: None,
            continuity: None,
            pending_yield_count: pending_yields,
            new_output_delta: String::new(),
            stream_offset: 0,
        }
    }

    #[test]
    fn pure_views_construct_outside_nsh_engine_and_moods_auto_shift() {
        let _h = hero_view(112.0);
        let _s = silhouette_view(MascotMood::TurboGallop, 20.0);
        let _static = silhouette_view(MascotMood::NeedsYou, 20.0);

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
            detail_status(&single_running, false, &connected, 1),
            Some((MascotMood::RunGear1, "Working…"))
        );
        assert_eq!(
            detail_status(&single_running, false, &connected, 2),
            Some((MascotMood::TurboGallop, "Running at full speed…"))
        );
        assert_eq!(
            detail_status(&single_running, true, &connected, 2),
            Some((MascotMood::NeedsYou, "Waiting for your decision"))
        );
        assert_eq!(
            detail_status(&single_running, false, &TransportState::Connecting, 1),
            Some((MascotMood::RunGear1, "Connecting…"))
        );
        assert_eq!(
            detail_status(
                &single_running,
                false,
                &TransportState::Offline {
                    reason: "lost".into()
                },
                1
            ),
            Some((MascotMood::Error, "Host offline"))
        );
    }

    #[test]
    fn hero_idle_reset_sets_epoch_to_current_tick() {
        LAST_TICK.store(240, Ordering::Relaxed);
        reset_hero_idle();
        assert_eq!(HERO_EPOCH.load(Ordering::Relaxed), 240);
        assert_eq!(HERO_BOOP_UNTIL.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn should_animate_state_only_ticks_when_visible_screen_animates() {
        let mut state = MobileUiState {
            route: MobileRoute::Home,
            transport_state: TransportState::Offline {
                reason: "timeout".into(),
            },
            ..MobileUiState::default()
        };
        // Empty Home shows animated hero.
        assert!(should_animate_state(&state));

        // Non-empty quiet Home does NOT tick even when transport is Offline.
        let idle_ws = sample_ws(WorkstreamActivity::Idle, 0);
        state.snapshot.workstreams.push(idle_ws.clone());
        assert!(!should_animate_state(&state));

        // Needs-you row renders static NeedsWave -> does NOT tick.
        state.snapshot.workstreams[0] = sample_ws(WorkstreamActivity::Running, 1);
        assert!(!should_animate_state(&state));

        // Live running row without pending yields -> ticks.
        state.snapshot.workstreams[0] = sample_ws(WorkstreamActivity::Running, 0);
        assert!(should_animate_state(&state));

        // Idle non-empty Detail does NOT tick even when another off-screen workstream runs.
        let mut other_idle = idle_ws;
        other_idle.agent_path = "/agent/99".to_string();
        state.snapshot.workstreams.push(other_idle);
        state.transport_state = TransportState::Connected {
            transport_path: "direct-quic".into(),
        };
        state.route = MobileRoute::WorkstreamDetail {
            agent_path: "/agent/99".into(),
        };
        state.tape_by_agent.insert(
            "/agent/99".into(),
            vec![crate::ap_model::TapeEntry::Assistant {
                text: "Done".into(),
            }],
        );
        assert!(!should_animate_state(&state));

        // Offline Detail renders animated Error silhouette -> ticks.
        state.transport_state = TransportState::Offline {
            reason: "lost".into(),
        };
        assert!(should_animate_state(&state));
    }
}
