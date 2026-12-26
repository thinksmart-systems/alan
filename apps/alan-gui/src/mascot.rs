//! Desktop mascot wiring for Alan.app built on the shared [`core`] S2 pixel engine.
//!
//! Derives two-gear silhouette moods directly from [`AgentPhase`] + [`Instance`]
//! concurrency (`RunGear1` bipedal run vs. `TurboGallop` quadruped real-rabbit
//! sprint) and drives a single thread-local shared clock that pauses whenever no
//! animated mascot is mounted or macOS Reduce Motion is enabled.

#[path = "mascot_core.rs"]
mod core;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use nsh_core::element::cleanup;
use nsh_core::prelude::*;

use crate::activity::AgentPhase;
use crate::components::ink;
use crate::model::Activity;
use crate::state::{Instance, Link};

pub use self::core::{
    FRAME_COUNT, Frame, HeroSurface, MascotMood, SPRITE_HEIGHT, SPRITE_WIDTH, TICK_MS,
    frame_for_tick, hero_image, silhouette_image,
};

thread_local! {
    static ANIMATED_MOUNT_COUNT: Cell<usize> = const { Cell::new(0) };
    static LAST_TICK: Cell<u64> = const { Cell::new(0) };
    static TICK_SIGNAL: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
    static ACTIVE_SIGNAL: RefCell<Option<Signal<usize>>> = const { RefCell::new(None) };
}

/// Derives the S2 mascot mood from an already-computed [`AgentPhase`] and
/// live [`Instance`] concurrency, avoiding duplicated phase precedence rules.
pub(crate) fn mood_for_phase(phase: AgentPhase, instance: &Instance, has_live: bool) -> MascotMood {
    match phase {
        AgentPhase::Error => MascotMood::Error,
        AgentPhase::Waiting => MascotMood::NeedsYou,
        AgentPhase::Done => MascotMood::Done,
        AgentPhase::Working | AgentPhase::Thinking => {
            if instance.link != Link::Live || !instance.snap_current() {
                return MascotMood::RunGear1;
            }
            let snap = &instance.snap;
            let running_tools = snap
                .actions
                .iter()
                .filter(|a| a.running_in_current_turn())
                .count();
            let running_peers = snap
                .peers
                .iter()
                .filter(|p| p.activity == Activity::Running)
                .count();
            if running_tools >= 2 || running_peers >= 1 {
                MascotMood::TurboGallop
            } else if running_tools == 1 {
                MascotMood::RunGear1
            } else if has_live {
                MascotMood::Typing
            } else {
                MascotMood::Thinking
            }
        }
    }
}

/// Convenience helper mapping a focused [`Instance`] onto its S2 mascot mood.
pub fn mood_for_instance(instance: &Instance, has_live: bool) -> Option<MascotMood> {
    let phase = instance.agent_phase(has_live)?;
    Some(mood_for_phase(phase, instance, has_live))
}

/// Semantic tint for monochrome status silhouettes in conversation lines.
pub fn silhouette_tint(mood: MascotMood) -> Hsla {
    match mood {
        MascotMood::TurboGallop => ink::accent(),
        MascotMood::RunGear1 | MascotMood::Done => ink::run(),
        MascotMood::NeedsYou => ink::wait(),
        MascotMood::Error => ink::danger(),
        MascotMood::Thinking | MascotMood::Typing => ink::text(),
        MascotMood::Idle | MascotMood::Chill => ink::muted(),
    }
}

/// Installs the single shared app-level mascot clock inside `App()`.
///
/// Tracks the boolean `active > 0 && !reduce_motion()` edge via a `computed`
/// memo so mounting/unmounting additional animated mascots (`1 -> 2 -> 1`)
/// never restarts or cancels the running interval, while NSH's effect owner
/// automatically cancels it on `true -> false` or window unmount.
pub fn install_clock() {
    let tick = signal(LAST_TICK.with(Cell::get));
    let active = signal(ANIMATED_MOUNT_COUNT.with(Cell::get));
    TICK_SIGNAL.with(|slot| *slot.borrow_mut() = Some(tick));
    ACTIVE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(active));
    let should_run = computed(move || active.get() > 0 && !reduce_motion());

    effect(move || {
        if should_run.get() {
            drop(set_interval(Duration::from_millis(TICK_MS), move || {
                let next = LAST_TICK.with(|c| {
                    let v = c.get().wrapping_add(1);
                    c.set(v);
                    v
                });
                let _ = tick.try_set(next);
            }));
        }
    });
    cleanup(|| {
        TICK_SIGNAL.with(|slot| *slot.borrow_mut() = None);
        ACTIVE_SIGNAL.with(|slot| *slot.borrow_mut() = None);
    });
}

fn current_tick() -> u64 {
    TICK_SIGNAL
        .with(|slot| slot.borrow().and_then(|sig| sig.try_get()))
        .unwrap_or_else(|| LAST_TICK.with(Cell::get))
}

fn register_animator() {
    let count = ANIMATED_MOUNT_COUNT.with(|c| {
        let next = c.get().saturating_add(1);
        c.set(next);
        next
    });
    ACTIVE_SIGNAL.with(|slot| {
        if let Some(sig) = *slot.borrow() {
            let _ = sig.try_set(count);
        }
    });
    cleanup(|| {
        let next = ANIMATED_MOUNT_COUNT.with(|c| {
            let next = c.get().saturating_sub(1);
            c.set(next);
            next
        });
        ACTIVE_SIGNAL.with(|slot| {
            if let Some(sig) = *slot.borrow() {
                let _ = sig.try_set(next);
            }
        });
    });
}

/// Interactive True-Pixel hero mascot for Welcome, New Chat, and Empty surfaces.
///
/// Automatically breathes, blinks, glances over its shoulder, and settles into
/// Lo-Fi Chill after sustained idle. Clicking triggers a playful `DoneJump`
/// boop and resets the idle rhythm (suppressed when Reduce Motion is enabled).
pub fn hero(surface: HeroSurface) -> View {
    register_animator();
    let epoch = signal(LAST_TICK.with(Cell::get));
    let boop_until = signal(0u64);
    view()
        .cursor_pointer()
        .on_press(move || {
            if reduce_motion() {
                return;
            }
            let now = LAST_TICK.with(Cell::get);
            boop_until.set(now.saturating_add(10));
            epoch.set(now.saturating_add(10));
        })
        .child(
            image(move || {
                let reduced = reduce_motion();
                let now = current_tick();
                let frame = if !reduced && now < boop_until.get() {
                    Frame::DoneJump
                } else {
                    let elapsed = now.saturating_sub(epoch.get());
                    frame_for_tick(MascotMood::Idle, elapsed, reduced)
                };
                hero_image(frame, surface)
            })
            .w_full()
            .h_full(),
        )
}

/// Compact monochrome pixel silhouette micro-animation for inline status lines.
///
/// Static moods (`Thinking`, `Typing`, `NeedsYou`, `Done`) render directly
/// without subscribing to the 13.3 Hz animation clock.
pub fn silhouette(mood: MascotMood, size: f32, tint: impl Fn() -> Hsla + 'static) -> View {
    let img = if mood.is_animated() {
        register_animator();
        image(move || {
            let frame = frame_for_tick(mood, current_tick(), reduce_motion());
            silhouette_image(frame)
        })
    } else {
        image(silhouette_image(mood.static_frame()))
    };
    view()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .child(img.w_full().h_full().tint_color(tint))
}

/// Monochrome silhouette tinted with the semantic color of `mood`.
pub fn status_silhouette(mood: MascotMood, size: f32) -> View {
    silhouette(mood, size, move || silhouette_tint(mood))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture construction"
)]
mod tests {
    use super::*;
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::client::Peer;
    use crate::model::{ActionReceipt, Message, PendingRequest, Role, RuntimeNotice};

    #[test]
    fn instance_state_auto_shifts_between_thinking_typing_gear1_and_turbo_gallop() {
        let mut inst = mock_live_instance("boot", "/agent/8", "/agent/8");
        inst.snap.activity = Activity::Idle;
        assert_eq!(mood_for_instance(&inst, false), None);

        inst.snap.activity = Activity::Running;
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::Thinking));
        assert_eq!(mood_for_instance(&inst, true), Some(MascotMood::Typing));

        inst.snap.actions.push(ActionReceipt::from_files(
            "a1",
            "edit_file",
            "running",
            r#"{"title":"Edit src/mascot.rs"}"#,
        ));
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::RunGear1));

        inst.snap.actions.push(ActionReceipt::from_files(
            "a2",
            "bash",
            "running",
            r#"{"title":"cargo test"}"#,
        ));
        assert_eq!(
            mood_for_instance(&inst, false),
            Some(MascotMood::TurboGallop)
        );

        inst.snap.actions.pop();
        inst.snap.peers.push(Peer {
            path: "/agent/9".into(),
            activity: Activity::Running,
            requests_complete: true,
            ..Default::default()
        });
        assert_eq!(
            mood_for_instance(&inst, false),
            Some(MascotMood::TurboGallop)
        );
        inst.snap.peers.clear();

        inst.snap.requests.push(PendingRequest::from_files(
            "r1",
            "confirmation",
            "Approve?",
            "",
        ));
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::NeedsYou));
        inst.snap.requests.clear();

        inst.snap.activity = Activity::Idle;
        inst.snap.actions.clear();
        inst.snap.messages.push(Message {
            source: None,
            command_id: None,
            output: None,
            role: Role::Assistant,
            text: "Done".into(),
        });
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::Done));

        inst.snap.notice = Some(RuntimeNotice {
            kind: "error",
            message: "Timeout".into(),
            is_error: true,
        });
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::Error));

        inst.snap.notice = None;
        inst.link = Link::Attaching;
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::RunGear1));

        inst.link = Link::Lost("eof".into());
        assert_eq!(mood_for_instance(&inst, false), Some(MascotMood::Error));
    }

    #[test]
    fn hero_and_status_silhouette_track_mount_cleanup_and_1_to_2_to_1_transitions() {
        let before = ANIMATED_MOUNT_COUNT.with(Cell::get);
        let (mut harness, (show_first, show_second)) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
                install_clock();
                let show_first = signal(true);
                let show_second = signal(false);
                let root = view()
                    .child(when(
                        move || show_first.get(),
                        || hero(HeroSurface::Paper).w(px(96.0)).h(px(96.0)),
                    ))
                    .child(when(
                        move || show_second.get(),
                        || status_silhouette(MascotMood::TurboGallop, 24.0),
                    ))
                    .child(status_silhouette(MascotMood::Thinking, 24.0));
                (root, (show_first, show_second))
            });
        harness.with_agent(move |_| {
            // Hero (Idle) is animated; Thinking is static (0 animators).
            assert_eq!(ANIMATED_MOUNT_COUNT.with(Cell::get), before + 1);
            // Transition 1 -> 2 -> 1 -> 0 must cleanly invoke every cleanup hook.
            show_second.set(true);
        });
        harness.with_agent(move |_| {
            assert_eq!(ANIMATED_MOUNT_COUNT.with(Cell::get), before + 2);
            show_second.set(false);
        });
        harness.with_agent(move |_| {
            assert_eq!(ANIMATED_MOUNT_COUNT.with(Cell::get), before + 1);
            show_first.set(false);
        });
        harness.with_agent(move |_| {
            assert_eq!(ANIMATED_MOUNT_COUNT.with(Cell::get), before);
        });
        drop(harness);
    }
}
