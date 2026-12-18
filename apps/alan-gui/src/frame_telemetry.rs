//! Lightweight 120FPS frame-budget telemetry tracker for `alan-gui`.
//!
//! Records frame render durations into a bounded ring buffer, computes P50/P95/P99
//! and max latencies against the 8.33ms (120Hz) budget, and emits structured
//! `tracing` events when enabled (`ALAN_GUI_FRAME_TELEMETRY=1`).
//!
//! Disabled by default with a single `AtomicBool` fast path so normal runs pay
//! zero locking or sorting overhead.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Target frame budget for 120FPS rendering (8.333ms).
pub const FRAME_BUDGET_120FPS: Duration = Duration::from_micros(8_333);

/// Default sliding window size (1 second at 120FPS).
pub const DEFAULT_WINDOW_FRAMES: usize = 120;

/// Environment variable that enables frame-budget telemetry (`1` or `true`).
pub const FRAME_TELEMETRY_ENV: &str = "ALAN_GUI_FRAME_TELEMETRY";

/// Summary statistics for a recorded window of frame durations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameBudgetStats {
    /// Total number of frames recorded since the tracker started.
    pub sample_count: u64,
    /// Number of samples currently in the sliding window.
    pub window_len: usize,
    /// Cumulative number of frames exceeding `budget_us`.
    pub over_budget_count: u64,
    /// Configured frame budget in microseconds.
    pub budget_us: u64,
    /// 50th percentile frame duration in the window (microseconds).
    pub p50_us: u64,
    /// 95th percentile frame duration in the window (microseconds).
    pub p95_us: u64,
    /// 99th percentile frame duration in the window (microseconds).
    pub p99_us: u64,
    /// Maximum frame duration in the window (microseconds).
    pub max_us: u64,
}

impl FrameBudgetStats {
    /// Returns `true` when P95 or P99 exceeds the configured frame budget.
    pub const fn is_over_budget(&self) -> bool {
        self.p95_us > self.budget_us || self.p99_us > self.budget_us
    }
}

/// Bounded ring-buffer tracker for frame render latencies.
#[derive(Debug)]
pub struct FrameBudgetTracker {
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
    /// Create a tracker with explicit enablement, window capacity, and frame budget.
    pub fn new(enabled: bool, window_capacity: usize, budget: Duration) -> Self {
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

    /// Create a 120FPS tracker whose enablement is controlled by [`FRAME_TELEMETRY_ENV`].
    pub fn from_env() -> Self {
        let enabled = parse_env_flag(std::env::var(FRAME_TELEMETRY_ENV).ok().as_deref());
        Self::new(enabled, DEFAULT_WINDOW_FRAMES, FRAME_BUDGET_120FPS)
    }

    /// Whether telemetry recording and emission are enabled.
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Record one frame duration. When enabled, emits a structured `tracing` event
    /// every `window_capacity` frames and returns the emitted [`FrameBudgetStats`].
    pub fn record(&mut self, duration: Duration) -> Option<FrameBudgetStats> {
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

    /// Compute current percentile statistics over the active window without emitting.
    pub fn snapshot(&mut self) -> Option<FrameBudgetStats> {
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
            "120fps frame budget exceeded"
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
            "120fps frame budget summary"
        );
    }
}

static GLOBAL_ENABLED: OnceLock<AtomicBool> = OnceLock::new();
static GLOBAL_TRACKER: OnceLock<Mutex<FrameBudgetTracker>> = OnceLock::new();

fn global_enabled() -> bool {
    GLOBAL_ENABLED
        .get_or_init(|| {
            AtomicBool::new(parse_env_flag(
                std::env::var(FRAME_TELEMETRY_ENV).ok().as_deref(),
            ))
        })
        .load(Ordering::Relaxed)
}

/// Start a render-frame timer when `ALAN_GUI_FRAME_TELEMETRY` is enabled, or
/// return `None` with zero locking when disabled.
pub fn begin_frame() -> Option<Instant> {
    global_enabled().then(Instant::now)
}

/// Finish a render-frame timer started by [`begin_frame`].
pub fn finish_frame(started: Option<Instant>) {
    let Some(started) = started else {
        return;
    };
    let tracker = GLOBAL_TRACKER.get_or_init(|| {
        Mutex::new(FrameBudgetTracker::new(
            true,
            DEFAULT_WINDOW_FRAMES,
            FRAME_BUDGET_120FPS,
        ))
    });
    let mut guard = tracker
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = guard.record(started.elapsed());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_tracker_is_a_no_op() {
        let mut tracker = FrameBudgetTracker::new(false, 4, FRAME_BUDGET_120FPS);
        assert!(!tracker.is_enabled());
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
}
