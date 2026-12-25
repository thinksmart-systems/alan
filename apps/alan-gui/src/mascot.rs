//! Desktop mascot wiring for Alan.app built on the shared [`core`] S2 pixel engine.
//!
//! Maps live [`Instance`] activity onto two-gear silhouette micro-animations
//! (`RunGear1` bipedal run vs. `TurboGallop` quadruped real-rabbit sprint) and
//! drives a single thread-local shared animation clock that pauses whenever no
//! animated mascot is mounted or macOS Reduce Motion is enabled.

#[path = "mascot_core.rs"]
mod core;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use nsh_core::element::cleanup;
use nsh_core::prelude::*;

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

/// Maps a focused [`Instance`] and live-output flag onto the S2 mascot mood,
/// including automatic two-gear shifting between Gear 1 (bipedal run) and
/// Gear 2 (quadruped turbo gallop).
pub fn mood_for_instance(instance: &Instance, has_live: bool) -> Option<MascotMood> {
    if matches!(instance.link, Link::Lost(_))
        || instance.snap.child_issue.is_some()
        || instance.snap.notice.as_ref().is_some_and(|n| n.is_error)
    {
        return Some(MascotMood::Error);
    }
    if instance.link != Link::Live || !instance.snap_current() {
        return Some(MascotMood::RunGear1);
    }
    let snap = &instance.snap;
    if !snap.requests.is_empty() || snap.activity == Activity::Paused || snap.queue.paused {
        return Some(MascotMood::NeedsYou);
    }
    let running_tools = snap.actions.iter().filter(|a| a.running()).count();
    let running_peers = snap
        .peers
        .iter()
        .filter(|p| p.activity == Activity::Running)
        .count();
    let active_turn = snap.activity == Activity::Running
        || has_live
        || !snap.queue.active_submission_ids.is_empty();
    if active_turn {
        if running_tools >= 2 || running_peers >= 1 {
            return Some(MascotMood::TurboGallop);
        }
        if running_tools == 1 {
            return Some(MascotMood::RunGear1);
        }
        if has_live {
            return Some(MascotMood::Typing);
        }
        return Some(MascotMood::Thinking);
    }
    if snap
        .actions
        .iter()
        .rev()
        .find(|a| a.in_current_turn)
        .is_some_and(|a| a.failed())
    {
        return Some(MascotMood::Error);
    }
    let has_work = !snap.messages.is_empty()
        || !snap.actions.is_empty()
        || snap.telemetry.turns.is_some_and(|n| n > 0);
    has_work.then_some(MascotMood::Done)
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
/// The interval only ticks when at least one animated mascot view is mounted
/// and macOS Reduce Motion is off.
pub fn install_clock() {
    let tick = signal(0u64);
    let active = signal(ANIMATED_MOUNT_COUNT.with(Cell::get));
    TICK_SIGNAL.with(|slot| *slot.borrow_mut() = Some(tick));
    ACTIVE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(active));
    let running_task: Stored<Option<Spawned<()>>> = stored(None);

    effect(move || {
        let should_run = active.get() > 0 && !reduce_motion();
        if should_run {
            if running_task.with(|t| t.is_none()) {
                let task = set_interval(Duration::from_millis(TICK_MS), move || {
                    let next = LAST_TICK.with(|c| {
                        let v = c.get().wrapping_add(1);
                        c.set(v);
                        v
                    });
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
/// boop and resets the idle rhythm.
pub fn hero(surface: HeroSurface) -> View {
    register_animator();
    let epoch = signal(LAST_TICK.with(Cell::get));
    let boop_until = signal(0u64);
    view()
        .cursor_pointer()
        .on_press(move || {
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
pub fn silhouette(mood: MascotMood, size: f32, tint: impl Fn() -> Hsla + 'static) -> View {
    if mood.is_animated() {
        register_animator();
    }
    view().flex_shrink_0().w(px(size)).h(px(size)).child(
        image(move || {
            let frame = frame_for_tick(mood, current_tick(), reduce_motion());
            silhouette_image(frame)
        })
        .w_full()
        .h_full()
        .tint_color(tint),
    )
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
    fn hero_and_status_silhouette_mount_and_clean_up_animator_count() {
        let before = ANIMATED_MOUNT_COUNT.with(Cell::get);
        let (mut harness, _) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            install_clock();
            let root = view()
                .child(hero(HeroSurface::Paper).w(px(96.0)).h(px(96.0)))
                .child(status_silhouette(MascotMood::TurboGallop, 24.0))
                .child(status_silhouette(MascotMood::Thinking, 24.0));
            (root, ())
        });
        harness.with_agent(move |_| {
            assert_eq!(ANIMATED_MOUNT_COUNT.with(Cell::get), before + 2);
        });
        drop(harness);
    }
}
