//! Instance-level concurrency soft caps and rate-limit backpressure for async workstreams.

use std::time::{Duration, Instant};

use super::super::project_workstreams::WorkstreamWriteMode;
use super::AsyncWorkstreamInfo;

/// Default soft cap for concurrent read-only background workstreams in one instance.
pub const DEFAULT_MAX_CONCURRENT_READONLY_WORKSTREAMS: usize = 6;
/// Default soft cap for concurrent writable background workstreams in one instance.
pub const DEFAULT_MAX_CONCURRENT_WRITE_WORKSTREAMS: usize = 2;

/// Configurable per-instance concurrency soft limits for background workstreams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkstreamConcurrencyLimits {
    pub max_readonly: usize,
    pub max_writers: usize,
}

impl Default for WorkstreamConcurrencyLimits {
    fn default() -> Self {
        Self {
            max_readonly: DEFAULT_MAX_CONCURRENT_READONLY_WORKSTREAMS,
            max_writers: DEFAULT_MAX_CONCURRENT_WRITE_WORKSTREAMS,
        }
    }
}

/// Reason a new background workstream fan-out is rejected before launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchCapacityRejection {
    ConcurrencyLimitReached {
        kind: &'static str,
        active: usize,
        limit: usize,
    },
    RateLimitBackoff {
        remaining_secs: u64,
        reason: String,
    },
}

impl LaunchCapacityRejection {
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::ConcurrencyLimitReached { .. } => "concurrency_limit_reached",
            Self::RateLimitBackoff { .. } => "rate_limit_backoff",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::ConcurrencyLimitReached {
                kind,
                active,
                limit,
            } => format!(
                "Cannot launch another background {kind} workstream: {active} active (limit {limit}). Wait for an active workstream to finish before fanning out further."
            ),
            Self::RateLimitBackoff {
                remaining_secs,
                reason,
            } => format!(
                "Background workstream fan-out paused for {remaining_secs}s due to rate-limit backoff ({reason})."
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct RateLimitBackoffState {
    pub(super) until: Instant,
    pub(super) reason: String,
}

pub(super) fn is_writer_mode(mode: Option<WorkstreamWriteMode>) -> bool {
    !matches!(mode, Some(WorkstreamWriteMode::ReadOnly))
}

pub(super) fn evaluate_launch_capacity<'a>(
    active_infos: impl Iterator<Item = &'a AsyncWorkstreamInfo>,
    limits: WorkstreamConcurrencyLimits,
    backoff: Option<&RateLimitBackoffState>,
    request_is_writer: bool,
    now: Instant,
) -> Result<(), LaunchCapacityRejection> {
    if let Some(backoff) = backoff
        && backoff.until > now
    {
        let remaining = backoff.until.saturating_duration_since(now);
        let remaining_secs = remaining.as_secs().max(1);
        return Err(LaunchCapacityRejection::RateLimitBackoff {
            remaining_secs,
            reason: backoff.reason.clone(),
        });
    }

    let mut active_readonly = 0usize;
    let mut active_writers = 0usize;
    for info in active_infos {
        if is_writer_mode(info.write_mode) {
            active_writers += 1;
        } else {
            active_readonly += 1;
        }
    }

    if request_is_writer {
        if active_writers >= limits.max_writers {
            return Err(LaunchCapacityRejection::ConcurrencyLimitReached {
                kind: "write",
                active: active_writers,
                limit: limits.max_writers,
            });
        }
    } else if active_readonly >= limits.max_readonly {
        return Err(LaunchCapacityRejection::ConcurrencyLimitReached {
            kind: "read_only",
            active: active_readonly,
            limit: limits.max_readonly,
        });
    }

    Ok(())
}

pub(super) fn clamp_backoff_duration(duration: Duration) -> Duration {
    duration.clamp(Duration::from_secs(1), Duration::from_secs(300))
}

impl super::AsyncWorkstreamRegistry {
    /// Override per-instance concurrency soft caps for background workstreams.
    pub fn set_concurrency_limits(&self, limits: WorkstreamConcurrencyLimits) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.concurrency_limits = limits;
    }

    /// Record a shared rate-limit backoff window (e.g. after 429 pressure) that pauses new fan-out.
    pub fn record_rate_limit_backoff(&self, duration: Duration, reason: impl Into<String>) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let until = Instant::now() + clamp_backoff_duration(duration);
        let reason = reason.into();
        match &mut state.rate_limit_backoff {
            Some(existing) if existing.until >= until => {}
            slot => {
                *slot = Some(RateLimitBackoffState { until, reason });
            }
        }
    }

    /// Clear any active rate-limit backoff window.
    pub fn clear_rate_limit_backoff(&self) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        state.rate_limit_backoff = None;
    }

    /// Check whether a new background workstream launch fits within instance caps and backoff state.
    pub(crate) fn check_launch_capacity(
        &self,
        write_mode: Option<WorkstreamWriteMode>,
    ) -> Result<(), LaunchCapacityRejection> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if state
            .rate_limit_backoff
            .as_ref()
            .is_some_and(|b| b.until <= now)
        {
            state.rate_limit_backoff = None;
        }
        evaluate_launch_capacity(
            state.active.values().map(|entry| &entry.info),
            state.concurrency_limits,
            state.rate_limit_backoff.as_ref(),
            is_writer_mode(write_mode),
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_rate_limit_backoff_keeps_max_until_deadline() {
        let registry = super::super::AsyncWorkstreamRegistry::new();
        registry.record_rate_limit_backoff(Duration::from_secs(120), "retry_after_120");
        registry.record_rate_limit_backoff(Duration::from_secs(10), "short_default_10");

        let rejection = registry
            .check_launch_capacity(None)
            .expect_err("backoff must stay active");
        match rejection {
            LaunchCapacityRejection::RateLimitBackoff {
                remaining_secs,
                reason,
            } => {
                assert!(
                    remaining_secs >= 100,
                    "shorter backoff must not truncate active 120s window, got {remaining_secs}s"
                );
                assert_eq!(reason, "retry_after_120");
            }
            other => panic!("unexpected rejection: {other:?}"),
        }

        // Extending with a longer deadline advances the window.
        registry.record_rate_limit_backoff(Duration::from_secs(240), "retry_after_240");
        let extended = registry
            .check_launch_capacity(None)
            .expect_err("extended backoff must be active");
        match extended {
            LaunchCapacityRejection::RateLimitBackoff {
                remaining_secs,
                reason,
            } => {
                assert!(remaining_secs >= 220, "got {remaining_secs}s");
                assert_eq!(reason, "retry_after_240");
            }
            other => panic!("unexpected rejection: {other:?}"),
        }
    }
}
