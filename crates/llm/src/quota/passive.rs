//! Passive quota signals for presets without a usage endpoint.
//!
//! Passive presets (`opencode_zen`, `openai`, `chatgpt`, `vertex_gemini`,
//! `typesafe`) expose `x-ratelimit-*`/`retry-after` headers. This tracker only
//! records what upstream reported: windows come from headers, cooldowns come
//! from explicit retry hints, and an absent balance stays `Unknown`.

use reqwest::header::HeaderMap;

use super::model::{AccountQuotaSnapshot, BalanceInfo, QuotaUnit, QuotaWindow};
use super::unix_timestamp;
use crate::failure_kind::ProviderFailureKind;
use crate::failure_kind::parse_retry_after_secs;
use crate::routing::ProviderPreset;

/// Rate-limit headers observed on a provider response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RateLimitHeaders {
    /// `x-ratelimit-limit-requests`.
    pub limit_requests: Option<u64>,
    /// `x-ratelimit-remaining-requests`.
    pub remaining_requests: Option<u64>,
    /// `x-ratelimit-reset-requests` interpreted as Unix seconds.
    pub reset_requests_at_unix: Option<i64>,
    /// `x-ratelimit-limit-tokens`.
    pub limit_tokens: Option<u64>,
    /// `x-ratelimit-remaining-tokens`.
    pub remaining_tokens: Option<u64>,
    /// `x-ratelimit-reset-tokens` interpreted as Unix seconds.
    pub reset_tokens_at_unix: Option<i64>,
    /// `retry-after` in whole seconds.
    pub retry_after_secs: Option<u64>,
}

impl RateLimitHeaders {
    /// Read the documented passive headers, ignoring absent or invalid values.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self {
            limit_requests: header_u64(headers, "x-ratelimit-limit-requests"),
            remaining_requests: header_u64(headers, "x-ratelimit-remaining-requests"),
            reset_requests_at_unix: header_i64(headers, "x-ratelimit-reset-requests"),
            limit_tokens: header_u64(headers, "x-ratelimit-limit-tokens"),
            remaining_tokens: header_u64(headers, "x-ratelimit-remaining-tokens"),
            reset_tokens_at_unix: header_i64(headers, "x-ratelimit-reset-tokens"),
            retry_after_secs: header_str(headers, "retry-after")
                .as_deref()
                .and_then(parse_retry_after_secs),
        }
    }

    /// Whether any header carried a value.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Quota windows derived strictly from reported headers.
    pub fn windows(&self) -> Vec<QuotaWindow> {
        let mut windows = Vec::new();
        if self.limit_requests.is_some()
            || self.remaining_requests.is_some()
            || self.reset_requests_at_unix.is_some()
        {
            let mut window = QuotaWindow::new("requests");
            window.unit = QuotaUnit::Requests;
            window.limit = self.limit_requests.map(|value| value as f64);
            window.remaining = self.remaining_requests.map(|value| value as f64);
            window.resets_at_unix = self.reset_requests_at_unix;
            if window.has_metric() {
                windows.push(window);
            }
        }
        if self.limit_tokens.is_some()
            || self.remaining_tokens.is_some()
            || self.reset_tokens_at_unix.is_some()
        {
            let mut window = QuotaWindow::new("tokens");
            window.unit = QuotaUnit::Tokens;
            window.limit = self.limit_tokens.map(|value| value as f64);
            window.remaining = self.remaining_tokens.map(|value| value as f64);
            window.resets_at_unix = self.reset_tokens_at_unix;
            if window.has_metric() {
                windows.push(window);
            }
        }
        windows
    }
}

/// One observed passive response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassiveQuotaObservation {
    /// HTTP status observed.
    pub status: u16,
    /// Classified retryable/fail-closed kind for error statuses.
    pub failure_kind: Option<ProviderFailureKind>,
    /// Explicit retry hint in seconds.
    pub retry_after_secs: Option<u64>,
    /// Cooldown expiry derived only from an explicit retry hint.
    pub cooldown_until_unix: Option<i64>,
    /// Observation time in Unix seconds.
    pub observed_at_unix: i64,
}

/// Accumulates passive header and failure-cooldown signals per account.
#[derive(Debug, Clone)]
pub struct PassiveQuotaTracker {
    preset: ProviderPreset,
    headers: RateLimitHeaders,
    observation: Option<PassiveQuotaObservation>,
}

impl PassiveQuotaTracker {
    /// Create an empty tracker for one preset.
    pub fn new(preset: ProviderPreset) -> Self {
        Self {
            preset,
            headers: RateLimitHeaders::default(),
            observation: None,
        }
    }

    /// Record a response at the current wall-clock time.
    pub fn observe(&mut self, status: u16, headers: &HeaderMap) {
        self.observe_at(status, headers, unix_timestamp());
    }

    /// Record a response at an explicit time (deterministic tests).
    pub fn observe_at(&mut self, status: u16, headers: &HeaderMap, now_unix: i64) {
        let headers = RateLimitHeaders::from_headers(headers);
        let retry_after_secs = headers.retry_after_secs;
        let failure_kind = (status >= 400).then(|| ProviderFailureKind::classify_http(status, ""));
        let cooldown_until_unix = retry_after_secs
            .filter(|_| status >= 400)
            .map(|seconds| now_unix.saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX)));
        self.headers = headers;
        self.observation = Some(PassiveQuotaObservation {
            status,
            failure_kind,
            retry_after_secs,
            cooldown_until_unix,
            observed_at_unix: now_unix,
        });
    }

    /// Preset this tracker observes.
    pub fn preset(&self) -> ProviderPreset {
        self.preset
    }

    /// Most recent header snapshot.
    pub fn headers(&self) -> &RateLimitHeaders {
        &self.headers
    }

    /// Most recent observation, if any.
    pub fn observation(&self) -> Option<&PassiveQuotaObservation> {
        self.observation.as_ref()
    }

    /// Explicit cooldown expiry, when an upstream retry hint was present.
    pub fn cooldown_until_unix(&self) -> Option<i64> {
        self.observation
            .as_ref()
            .and_then(|observation| observation.cooldown_until_unix)
    }

    /// Whether an explicit retry hint is still active at `now_unix`.
    pub fn in_cooldown_at(&self, now_unix: i64) -> bool {
        self.cooldown_until_unix()
            .is_some_and(|until| now_unix < until)
    }

    /// Snapshot of header-derived windows; balance stays `Unknown`.
    pub fn snapshot(&self) -> AccountQuotaSnapshot {
        AccountQuotaSnapshot::reported(self.preset, self.headers.windows(), BalanceInfo::Unknown)
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    header_str(headers, name).and_then(|value| value.parse::<u64>().ok())
}

fn header_i64(headers: &HeaderMap, name: &str) -> Option<i64> {
    header_str(headers, name).and_then(|value| value.parse::<i64>().ok())
}
