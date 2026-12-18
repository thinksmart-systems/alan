//! Lightweight 120FPS display-frame telemetry for `alan-gui`.
//!
//! When `ALAN_GUI_FRAME_TELEMETRY=1` is set, installs an owner-scoped display-frame
//! loop via `nsh_core::prelude::request_animation_frame`, measuring inter-frame
//! display intervals (reactive updates, layout, paint, and presentation) in a
//! bounded ring buffer and emitting structured `tracing` P50/P95/P99 summaries
//! against the 8.33ms (120Hz) budget.
//!
//! Disabled by default: returns immediately without spawning a task.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Target frame budget for 120FPS rendering (8.333ms).
const FRAME_BUDGET_120FPS: Duration = Duration::from_micros(8_333);

/// Default sliding window size (1 second at 120FPS).
const DEFAULT_WINDOW_FRAMES: usize = 120;

/// Environment variable that enables display-frame telemetry (`1` or `true`).
const FRAME_TELEMETRY_ENV: &str = "ALAN_GUI_FRAME_TELEMETRY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameBudgetStats {
    sample_count: u64,
    window_len: usize,
    over_budget_count: u64,
    budget_us: u64,
    p50_us: u64,
    p95_us: u64,
    p99_us: u64,
    max_us: u64,
}

impl FrameBudgetStats {
    const fn is_over_budget(&self) -> bool {
        self.p95_us > self.budget_us || self.p99_us > self.budget_us
    }
}

#[derive(Debug)]
struct FrameBudgetTracker {
    enabled: bool,
    window_capacity: usize,
    report_interval: u64,
    budget_us: u64,
    sample_count: u64,
    over_budget_count: u64,
    samples_us: VecDeque<u64>,
    scratch: Vec<u64>,
}

impl FrameBudgetTracker {
    fn new(enabled: bool, window_capacity: usize, budget: Duration) -> Self {
        let cap = window_capacity.max(1);
        let budget_us = duration_to_us(budget);
        Self {
            enabled,
            window_capacity: cap,
            report_interval: cap as u64,
            budget_us,
            sample_count: 0,
            over_budget_count: 0,
            samples_us: VecDeque::with_capacity(if enabled { cap } else { 0 }),
            scratch: Vec::with_capacity(if enabled { cap } else { 0 }),
        }
    }

    fn record(&mut self, duration: Duration) -> Option<FrameBudgetStats> {
        if !self.enabled {
            return None;
        }
        let us = duration_to_us(duration);
        self.sample_count = self.sample_count.saturating_add(1);
        if us > self.budget_us {
            self.over_budget_count = self.over_budget_count.saturating_add(1);
        }
        if self.samples_us.len() == self.window_capacity {
            let _ = self.samples_us.pop_front();
        }
        self.samples_us.push_back(us);

        if self.sample_count.is_multiple_of(self.report_interval) {
            let stats = self.compute_stats()?;
            emit_tracing(&stats);
            Some(stats)
        } else {
            None
        }
    }

    #[cfg(test)]
    fn snapshot(&mut self) -> Option<FrameBudgetStats> {
        if !self.enabled {
            return None;
        }
        self.compute_stats()
    }

    fn compute_stats(&mut self) -> Option<FrameBudgetStats> {
        if self.samples_us.is_empty() {
            return None;
        }
        self.scratch.clear();
        self.scratch.extend(self.samples_us.iter().copied());
        self.scratch.sort_unstable();
        let len = self.scratch.len();
        let p50_us = percentile_sorted(&self.scratch, 50);
        let p95_us = percentile_sorted(&self.scratch, 95);
        let p99_us = percentile_sorted(&self.scratch, 99);
        let max_us = self.scratch[len - 1];
        Some(FrameBudgetStats {
            sample_count: self.sample_count,
            window_len: len,
            over_budget_count: self.over_budget_count,
            budget_us: self.budget_us,
            p50_us,
            p95_us,
            p99_us,
            max_us,
        })
    }
}

fn duration_to_us(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn percentile_sorted(sorted: &[u64], pct: usize) -> u64 {
    debug_assert!(!sorted.is_empty());
    let len = sorted.len();
    let rank = (len * pct).div_ceil(100);
    let idx = rank.saturating_sub(1).min(len - 1);
    sorted[idx]
}

fn parse_env_flag(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim),
        Some("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

fn emit_tracing(stats: &FrameBudgetStats) {
    if stats.is_over_budget() {
        tracing::warn!(
            target: "alan_gui::frame_telemetry",
            sample_count = stats.sample_count,
            window_len = stats.window_len,
            over_budget_count = stats.over_budget_count,
            budget_us = stats.budget_us,
            p50_us = stats.p50_us,
            p95_us = stats.p95_us,
            p99_us = stats.p99_us,
            max_us = stats.max_us,
            "120fps display frame budget exceeded"
        );
    } else {
        tracing::info!(
            target: "alan_gui::frame_telemetry",
            sample_count = stats.sample_count,
            window_len = stats.window_len,
            over_budget_count = stats.over_budget_count,
            budget_us = stats.budget_us,
            p50_us = stats.p50_us,
            p95_us = stats.p95_us,
            p99_us = stats.p99_us,
            max_us = stats.max_us,
            "120fps display frame budget summary"
        );
    }
}

struct DisplayFrameLoop {
    previous: Option<Instant>,
    tracker: FrameBudgetTracker,
}

fn schedule_next_frame(state: Rc<RefCell<DisplayFrameLoop>>) {
    drop(nsh_core::prelude::request_animation_frame(move |at| {
        {
            let mut loop_state = state.borrow_mut();
            if let Some(previous) = loop_state.previous.replace(at) {
                let _ = loop_state
                    .tracker
                    .record(at.saturating_duration_since(previous));
            }
        }
        schedule_next_frame(state);
    }));
}

/// Install the display-frame telemetry loop on the current NSH window owner
/// when `ALAN_GUI_FRAME_TELEMETRY` is enabled. No-op when disabled.
pub(crate) fn install() {
    if !parse_env_flag(std::env::var(FRAME_TELEMETRY_ENV).ok().as_deref()) {
        return;
    }
    let state = Rc::new(RefCell::new(DisplayFrameLoop {
        previous: None,
        tracker: FrameBudgetTracker::new(true, DEFAULT_WINDOW_FRAMES, FRAME_BUDGET_120FPS),
    }));
    schedule_next_frame(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_tracker_is_a_no_op() {
        let mut tracker = FrameBudgetTracker::new(false, 4, FRAME_BUDGET_120FPS);
        for _ in 0..8 {
            assert!(tracker.record(Duration::from_millis(20)).is_none());
        }
        assert!(tracker.snapshot().is_none());
    }

    #[test]
    fn enabled_tracker_computes_percentiles_and_over_budget_counts() {
        let mut tracker = FrameBudgetTracker::new(true, 10, FRAME_BUDGET_120FPS);
        let mut emitted = None;
        for ms in 1..=10_u64 {
            emitted = tracker.record(Duration::from_millis(ms));
            if ms < 10 {
                assert!(emitted.is_none());
            }
        }
        let Some(stats) = emitted else {
            panic!("expected summary emission on 10th frame");
        };
        assert_eq!(stats.sample_count, 10);
        assert_eq!(stats.window_len, 10);
        assert_eq!(stats.budget_us, 8_333);
        // 9ms and 10ms exceed 8.333ms.
        assert_eq!(stats.over_budget_count, 2);
        assert_eq!(stats.p50_us, 5_000);
        assert_eq!(stats.p95_us, 10_000);
        assert_eq!(stats.p99_us, 10_000);
        assert_eq!(stats.max_us, 10_000);
        assert!(stats.is_over_budget());
    }

    #[test]
    fn ring_buffer_evicts_old_spikes_and_recovers_within_budget() {
        let mut tracker = FrameBudgetTracker::new(true, 4, FRAME_BUDGET_120FPS);
        for _ in 0..4 {
            let _ = tracker.record(Duration::from_millis(15));
        }
        let Some(spiky) = tracker.snapshot() else {
            panic!("expected snapshot after spike window");
        };
        assert!(spiky.is_over_budget());

        let mut recovered = None;
        for _ in 0..4 {
            recovered = tracker.record(Duration::from_millis(4));
        }
        let Some(stats) = recovered else {
            panic!("expected emission after second window");
        };
        assert_eq!(stats.sample_count, 8);
        assert_eq!(stats.window_len, 4);
        assert_eq!(stats.over_budget_count, 4);
        assert_eq!(stats.p50_us, 4_000);
        assert_eq!(stats.p95_us, 4_000);
        assert_eq!(stats.p99_us, 4_000);
        assert_eq!(stats.max_us, 4_000);
        assert!(!stats.is_over_budget());
    }

    #[test]
    fn parse_env_flag_accepts_truthy_values_only() {
        assert!(parse_env_flag(Some("1")));
        assert!(parse_env_flag(Some("true")));
        assert!(parse_env_flag(Some("TRUE")));
        assert!(parse_env_flag(Some(" yes ")));
        assert!(!parse_env_flag(Some("0")));
        assert!(!parse_env_flag(Some("false")));
        assert!(!parse_env_flag(None));
    }

    #[test]
    fn workbench_root_headless_frames_record_real_telemetry() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = crate::state::Store::new();
            crate::desktop::install(store);
            crate::agent_bridge::install_agent_bridge(store);
            (crate::workbench_root(store), store)
        });

        // Warm up initial reactive graph before sampling 120 frames.
        harness.with_agent(move |_| {
            store.draft.set("warmup".into());
        });

        let mut tracker = FrameBudgetTracker::new(true, DEFAULT_WINDOW_FRAMES, FRAME_BUDGET_120FPS);
        let mut emitted = None;
        for frame in 0..DEFAULT_WINDOW_FRAMES {
            let started = Instant::now();
            harness.with_agent(move |registry| {
                store.draft.set(format!("frame-{frame}"));
                let _ = registry.snapshot(&nsh_ui_sdk::AgentSnapshotOptions::default());
            });
            emitted = tracker.record(started.elapsed());
        }

        let Some(stats) = emitted else {
            panic!("expected telemetry summary after {DEFAULT_WINDOW_FRAMES} headless frames");
        };
        assert_eq!(stats.sample_count, DEFAULT_WINDOW_FRAMES as u64);
        assert_eq!(stats.window_len, DEFAULT_WINDOW_FRAMES);
        assert_eq!(stats.budget_us, 8_333);
        assert!(stats.p50_us <= stats.p95_us);
        assert!(stats.p95_us <= stats.p99_us);
        assert!(stats.p99_us <= stats.max_us);
    }
}
