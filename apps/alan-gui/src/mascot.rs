//! Desktop mascot wiring for Alan.app built on the shared [`core`] S2 pixel engine.
//!
//! Derives two-gear silhouette moods directly from [`AgentPhase`] + [`Instance`]
//! concurrency (`RunGear1` bipedal run vs. `TurboGallop` quadruped real-rabbit
//! sprint) and drives a single display-synchronized clock that pauses whenever no
//! animated mascot is mounted or macOS Reduce Motion is enabled.

#[path = "mascot_core.rs"]
mod core;

mod atlas;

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

const HOP_US: u64 = 10 * TICK_MS * 1000;
#[derive(Clone, Copy)]
struct Clock {
    us: Signal<u64>,
    mounted: Signal<Vec<Memo<bool>>>,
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

/// One display clock per desktop window. The owner cancels the task when the
/// last animation leaves, or when the system switches to Reduce Motion.
pub fn install_clock() {
    let clock = Clock {
        us: signal(0),
        mounted: signal(Vec::new()),
    };
    provide_context(clock);
    let running = computed(move || {
        !reduce_motion() && clock.mounted.with(|items| items.iter().any(Memo::get))
    });
    effect(move || {
        if running.get() {
            let base = clock.us.get_untracked();
            let start = nsh_core::time::now();
            drop(spawn(async move {
                loop {
                    let elapsed = next_frame().await.saturating_duration_since(start);
                    clock
                        .us
                        .set(base.saturating_add(elapsed.as_micros() as u64));
                }
            }));
        }
    });
}

fn register(animated: Memo<bool>) -> Option<Clock> {
    let clock = use_context::<Clock>()?;
    clock.mounted.update(|items| items.push(animated));
    cleanup(move || {
        if let Some(mut items) = untracked(|| clock.mounted.try_get()) {
            items.retain(|m| *m != animated);
            clock.mounted.try_set(items);
        }
    });
    Some(clock)
}

/// Hold each original pose until its deadline. Elapsed time skips missed
/// refreshes without accumulating drift or synthesizing in-between pixels.
fn playback(mood: MascotMood, us: u64, reduced: bool) -> Frame {
    if reduced {
        return mood.static_frame();
    }
    let ms = us / 1_000;
    let chill = |elapsed: u64| {
        if elapsed % 1050 < 650 {
            Frame::Chill1
        } else {
            Frame::Chill2
        }
    };
    match mood {
        // Six even steps in 675 ms, including the half-millisecond boundaries.
        MascotMood::RunGear1 => Frame::RUN_LOOP[((us % 675_000) / 112_500) as usize],
        MascotMood::TurboGallop => {
            // Hold extension and flight longer than recovery (450 ms total).
            let phase = ms % 450;
            let index = [55, 130, 235, 330, 400].partition_point(|end| *end <= phase);
            Frame::GALLOP_LOOP[index]
        }
        MascotMood::Idle => match ms {
            2700..2791 | 6300..6391 | 10350..10441 => Frame::IdleBlink,
            7800..8700 => Frame::BackTurn,
            13500.. => chill(ms - 13500),
            _ => Frame::Idle1,
        },
        MascotMood::Chill => chill(ms),
        _ => frame_for_tick(mood, ms / TICK_MS, false),
    }
}

/// A press lifts the whole jump sprite. Keep the original pixel grid at rest.
pub fn hero(surface: HeroSurface) -> View {
    let clock = register(computed(|| true));
    let now = move || clock.map_or(0, |c| c.us.get());
    let epoch = signal(untracked(now));
    let motion = computed(move || {
        if reduce_motion() {
            return (Frame::Idle1, 0.);
        }
        let t = now();
        let start = epoch.get();
        if t < start {
            let u = (start - t) as f32 / HOP_US as f32;
            return (Frame::DoneJump, -0.09 * 4. * u * (1. - u));
        }
        (playback(MascotMood::Idle, t - start, false), 0.)
    });
    let pose = computed(move || {
        let frame = motion.get().0;
        atlas::HERO.iter().position(|f| *f == frame).unwrap_or(1)
    });
    view()
        .cursor_pointer()
        .on_press(move || {
            if !reduce_motion() && clock.is_some() {
                epoch.set(now().saturating_add(HOP_US));
            }
        })
        .child(
            view()
                .w_full()
                .h_full()
                .overflow_hidden()
                .translate_y(move || relative(motion.get().1))
                .child(
                    image(atlas::hero(surface))
                        .image_rendering(nsh_core::ImageRendering::Pixelated)
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .w_full()
                        .h(relative(atlas::HERO.len() as f32))
                        .translate_y(move || {
                            relative(-(pose.get() as f32) / atlas::HERO.len() as f32)
                        }),
                ),
        )
}

/// Compact monochrome pixel silhouette for inline status lines.
pub fn silhouette(mood: MascotMood, size: f32, tint: impl Fn() -> Hsla + 'static) -> View {
    mask(move || mood, size, tint)
}

/// Keep one image mounted when agent activity or concurrency changes.
pub fn status_silhouette(mood: impl Fn() -> MascotMood + Copy + 'static, size: f32) -> View {
    mask(mood, size, move || silhouette_tint(mood()))
}

fn mask(
    mood: impl Fn() -> MascotMood + 'static,
    size: f32,
    tint: impl Fn() -> Hsla + 'static,
) -> View {
    let mood = computed(mood);
    let animated = computed(move || mood.get().is_animated());
    let clock = register(animated);
    let index = computed(move || {
        let us = if animated.get() {
            clock.map_or(0, |c| c.us.get())
        } else {
            0
        };
        playback(mood.get(), us, reduce_motion()) as usize
    });
    view()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .overflow_hidden()
        .child(
            image(atlas::status())
                .image_rendering(nsh_core::ImageRendering::Pixelated)
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .w(px(size * atlas::COLS as f32))
                .h(px(size * atlas::ROWS as f32))
                .translate_x(move || px(-size * (index.get() % atlas::COLS) as f32))
                .translate_y(move || px(-size * (index.get() / atlas::COLS) as f32))
                .tint_color(tint),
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
            frame: None,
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
    fn both_gaits_hold_only_drawn_poses_and_keep_their_periods_at_60_and_120_hz() {
        for (mood, frames, durations) in [
            (MascotMood::RunGear1, Frame::RUN_LOOP, [112_500; 6]),
            (
                MascotMood::TurboGallop,
                Frame::GALLOP_LOOP,
                [55_000, 75_000, 105_000, 95_000, 70_000, 50_000],
            ),
        ] {
            let mut start = 0;
            for (frame, duration) in frames.into_iter().zip(durations) {
                assert_eq!(playback(mood, start, false), frame);
                start += duration;
                assert_eq!(playback(mood, start - 1, false), frame);
            }
            assert_eq!(playback(mood, start, false), frames[0]);
            for hz in [60, 120] {
                let mut visible: Vec<_> = (0..)
                    .map(|n: u64| n * 1_000_000 / hz)
                    .take_while(|&us| us < start)
                    .map(|us| playback(mood, us, false))
                    .collect();
                visible.dedup();
                assert_eq!(visible, frames);
            }
            assert_eq!(playback(mood, u64::MAX, true), mood.static_frame());
            assert_eq!(
                playback(mood, u64::MAX, false),
                playback(mood, u64::MAX % start, false)
            );
        }
    }

    #[test]
    fn idle_blinks_glances_back_then_nods_and_stays_still_with_reduced_motion() {
        use Frame::*;
        for (ms, pose) in [
            (2699, Idle1),
            (2700, IdleBlink),
            (2790, IdleBlink),
            (2791, Idle1),
            (6300, IdleBlink),
            (7800, BackTurn),
            (8700, Idle1),
            (10350, IdleBlink),
            (13499, Idle1),
            (13500, Chill1),
            (14150, Chill2),
            (14550, Chill1),
        ] {
            assert_eq!(playback(MascotMood::Idle, ms * 1000, false), pose);
            assert!(atlas::HERO.contains(&pose));
            assert_eq!(playback(MascotMood::Idle, ms * 1000, true), Idle1);
        }
    }

    #[test]
    fn hero_and_status_silhouette_track_mount_cleanup_and_1_to_2_to_1_transitions() {
        let (mut harness, (show_first, show_second, active)) =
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
                        || status_silhouette(|| MascotMood::TurboGallop, 24.0),
                    ))
                    .child(status_silhouette(|| MascotMood::Thinking, 24.0));
                (
                    root,
                    (show_first, show_second, {
                        let clock = use_context::<Clock>().unwrap();
                        computed(move || {
                            clock
                                .mounted
                                .with(|items| items.iter().filter(|m| m.get()).count())
                        })
                    }),
                )
            });
        harness.with_agent(move |_| {
            // Hero (Idle) is animated; Thinking is static (0 animators).
            assert_eq!(active.get(), 1);
            // Transition 1 -> 2 -> 1 -> 0 must cleanly invoke every cleanup hook.
            show_second.set(true);
        });
        harness.with_agent(move |_| {
            assert_eq!(active.get(), 2);
            show_second.set(false);
        });
        harness.with_agent(move |_| {
            assert_eq!(active.get(), 1);
            show_first.set(false);
        });
        harness.with_agent(move |_| {
            assert_eq!(active.get(), 0);
        });
        drop(harness);
    }

    #[test]
    fn status_follows_display_time_and_stops_for_static_or_reduced_motion() {
        let manual = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let _scope = manual.enter();
        let (mut h, (mood, clock)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            install_clock();
            let mood = signal(MascotMood::Thinking);
            (
                status_silhouette(move || mood.get(), 24.),
                (mood, use_context::<Clock>().unwrap()),
            )
        });
        h.flush_tasks();
        assert!(!h.core().wants_frame());
        h.with_agent(move |_| mood.set(MascotMood::RunGear1));
        h.flush_tasks();
        let start = manual.now();
        for micros in [8333, 16666, 337500] {
            assert!(h.core().wants_frame());
            let at = start + std::time::Duration::from_micros(micros);
            manual.advance_to(at);
            h.core_mut().run_frame(at);
            h.flush_tasks();
            h.with_agent(move |_| assert_eq!(clock.us.get(), micros));
        }
        for reduce_motion in [true, false] {
            h.core_mut()
                .set_environment(nsh_core::element::Environment {
                    reduce_motion,
                    ..Default::default()
                });
            h.flush_tasks();
            assert_eq!(h.core().wants_frame(), !reduce_motion);
        }
        h.with_agent(move |_| mood.set(MascotMood::Done));
        h.flush_tasks();
        assert!(!h.core().wants_frame());
    }
}
