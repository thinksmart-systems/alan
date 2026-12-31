//! Passive quota signals for providers exposing response-header rate limits.
//!
//! Tracks OpenAI `x-ratelimit-*` (duration or timestamp resets), ChatGPT/Codex
//! `x-codex-*` usage & credit headers, Anthropic `anthropic-ratelimit-*` and
//! unified `5h`/`7d` headers, and explicit `retry-after` hints. Never invents
//! balances or extrapolates subscription limits from local token counts.

use std::sync::Arc;

use reqwest::header::HeaderMap;

use super::model::{
    AccountQuotaMeta, AccountQuotaSnapshot, BalanceInfo, QuotaAvailability, QuotaSource, QuotaUnit,
    QuotaWindow,
};
use super::time::{parse_reset_header_at, parse_timestamp_str};
use super::unix_timestamp;
use crate::failure_kind::{ProviderFailureKind, parse_retry_after_secs};
use crate::routing::ProviderPreset;

const SECS_PER_5H: u64 = 18_000;
const SECS_PER_7D: u64 = 604_800;

/// Rate-limit and passive usage headers observed on a provider HTTP response.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RateLimitHeaders {
    /// `x-ratelimit-limit-requests`.
    pub limit_requests: Option<u64>,
    /// `x-ratelimit-remaining-requests`.
    pub remaining_requests: Option<u64>,
    /// `x-ratelimit-reset-requests` normalized to Unix seconds.
    pub reset_requests_at_unix: Option<i64>,
    /// `x-ratelimit-limit-tokens`.
    pub limit_tokens: Option<u64>,
    /// `x-ratelimit-remaining-tokens`.
    pub remaining_tokens: Option<u64>,
    /// `x-ratelimit-reset-tokens` normalized to Unix seconds.
    pub reset_tokens_at_unix: Option<i64>,
    /// `retry-after` in whole seconds.
    pub retry_after_secs: Option<u64>,

    /// `x-codex-primary-used-percent` (`0.0..=100.0`).
    pub codex_primary_used_percent: Option<f64>,
    /// `x-codex-primary-window-minutes`.
    pub codex_primary_window_minutes: Option<u64>,
    /// `x-codex-primary-reset-at` in Unix seconds.
    pub codex_primary_reset_at_unix: Option<i64>,
    /// `x-codex-secondary-used-percent` (`0.0..=100.0`).
    pub codex_secondary_used_percent: Option<f64>,
    /// `x-codex-secondary-window-minutes`.
    pub codex_secondary_window_minutes: Option<u64>,
    /// `x-codex-secondary-reset-at` in Unix seconds.
    pub codex_secondary_reset_at_unix: Option<i64>,
    /// `x-codex-credits-balance`.
    pub codex_credits_balance: Option<f64>,
    /// Currency implied by `x-codex-credits-balance` (e.g. `"USD"` when prefixed with `$`).
    pub codex_credits_currency: Option<String>,
    /// `x-codex-credits-unlimited`.
    pub codex_credits_unlimited: Option<bool>,

    /// `anthropic-ratelimit-requests-limit`.
    pub anthropic_requests_limit: Option<u64>,
    /// `anthropic-ratelimit-requests-remaining`.
    pub anthropic_requests_remaining: Option<u64>,
    /// `anthropic-ratelimit-requests-reset` in Unix seconds.
    pub anthropic_requests_reset_at_unix: Option<i64>,
    /// `anthropic-ratelimit-input-tokens-limit`.
    pub anthropic_input_tokens_limit: Option<u64>,
    /// `anthropic-ratelimit-input-tokens-remaining`.
    pub anthropic_input_tokens_remaining: Option<u64>,
    /// `anthropic-ratelimit-input-tokens-reset` in Unix seconds.
    pub anthropic_input_tokens_reset_at_unix: Option<i64>,
    /// `anthropic-ratelimit-output-tokens-limit`.
    pub anthropic_output_tokens_limit: Option<u64>,
    /// `anthropic-ratelimit-output-tokens-remaining`.
    pub anthropic_output_tokens_remaining: Option<u64>,
    /// `anthropic-ratelimit-output-tokens-reset` in Unix seconds.
    pub anthropic_output_tokens_reset_at_unix: Option<i64>,
    /// `anthropic-ratelimit-tokens-limit`.
    pub anthropic_tokens_limit: Option<u64>,
    /// `anthropic-ratelimit-tokens-remaining`.
    pub anthropic_tokens_remaining: Option<u64>,
    /// `anthropic-ratelimit-tokens-reset` in Unix seconds.
    pub anthropic_tokens_reset_at_unix: Option<i64>,

    /// `anthropic-ratelimit-unified-5h-utilization` (`0.0..=1.0` fraction).
    pub anthropic_unified_5h_utilization: Option<f64>,
    /// `anthropic-ratelimit-unified-5h-reset` in Unix seconds.
    pub anthropic_unified_5h_reset_at_unix: Option<i64>,
    /// `anthropic-ratelimit-unified-5h-status` (e.g. `"allowed"`, `"rejected"`).
    pub anthropic_unified_5h_status: Option<String>,
    /// `anthropic-ratelimit-unified-7d-utilization` (`0.0..=1.0` fraction).
    pub anthropic_unified_7d_utilization: Option<f64>,
    /// `anthropic-ratelimit-unified-7d-reset` in Unix seconds.
    pub anthropic_unified_7d_reset_at_unix: Option<i64>,
    /// `anthropic-ratelimit-unified-7d-status` (e.g. `"allowed"`, `"rejected"`).
    pub anthropic_unified_7d_status: Option<String>,
}

impl RateLimitHeaders {
    /// Read documented passive headers at the current wall-clock time.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self::from_headers_at(headers, unix_timestamp())
    }

    /// Read documented passive headers anchored to an explicit `now_unix`
    /// (used for relative duration resets like `"6m0s"` and deterministic tests).
    pub fn from_headers_at(headers: &HeaderMap, now_unix: i64) -> Self {
        let (codex_credits_balance, codex_credits_currency) =
            header_credits(headers, "x-codex-credits-balance");
        Self {
            limit_requests: header_u64(headers, "x-ratelimit-limit-requests"),
            remaining_requests: header_u64(headers, "x-ratelimit-remaining-requests"),
            reset_requests_at_unix: header_str(headers, "x-ratelimit-reset-requests")
                .as_deref()
                .and_then(|value| parse_reset_header_at(value, now_unix)),
            limit_tokens: header_u64(headers, "x-ratelimit-limit-tokens"),
            remaining_tokens: header_u64(headers, "x-ratelimit-remaining-tokens"),
            reset_tokens_at_unix: header_str(headers, "x-ratelimit-reset-tokens")
                .as_deref()
                .and_then(|value| parse_reset_header_at(value, now_unix)),
            retry_after_secs: header_str(headers, "retry-after")
                .as_deref()
                .and_then(parse_retry_after_secs),

            codex_primary_used_percent: header_non_neg_f64(headers, "x-codex-primary-used-percent"),
            codex_primary_window_minutes: header_u64(headers, "x-codex-primary-window-minutes"),
            codex_primary_reset_at_unix: header_timestamp(headers, "x-codex-primary-reset-at"),
            codex_secondary_used_percent: header_non_neg_f64(
                headers,
                "x-codex-secondary-used-percent",
            ),
            codex_secondary_window_minutes: header_u64(headers, "x-codex-secondary-window-minutes"),
            codex_secondary_reset_at_unix: header_timestamp(headers, "x-codex-secondary-reset-at"),
            codex_credits_balance,
            codex_credits_currency,
            codex_credits_unlimited: header_bool(headers, "x-codex-credits-unlimited"),

            anthropic_requests_limit: header_u64(headers, "anthropic-ratelimit-requests-limit"),
            anthropic_requests_remaining: header_u64(
                headers,
                "anthropic-ratelimit-requests-remaining",
            ),
            anthropic_requests_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-requests-reset",
            ),
            anthropic_input_tokens_limit: header_u64(
                headers,
                "anthropic-ratelimit-input-tokens-limit",
            ),
            anthropic_input_tokens_remaining: header_u64(
                headers,
                "anthropic-ratelimit-input-tokens-remaining",
            ),
            anthropic_input_tokens_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-input-tokens-reset",
            ),
            anthropic_output_tokens_limit: header_u64(
                headers,
                "anthropic-ratelimit-output-tokens-limit",
            ),
            anthropic_output_tokens_remaining: header_u64(
                headers,
                "anthropic-ratelimit-output-tokens-remaining",
            ),
            anthropic_output_tokens_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-output-tokens-reset",
            ),
            anthropic_tokens_limit: header_u64(headers, "anthropic-ratelimit-tokens-limit"),
            anthropic_tokens_remaining: header_u64(headers, "anthropic-ratelimit-tokens-remaining"),
            anthropic_tokens_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-tokens-reset",
            ),

            anthropic_unified_5h_utilization: header_non_neg_f64(
                headers,
                "anthropic-ratelimit-unified-5h-utilization",
            ),
            anthropic_unified_5h_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-unified-5h-reset",
            ),
            anthropic_unified_5h_status: header_str(
                headers,
                "anthropic-ratelimit-unified-5h-status",
            ),
            anthropic_unified_7d_utilization: header_non_neg_f64(
                headers,
                "anthropic-ratelimit-unified-7d-utilization",
            ),
            anthropic_unified_7d_reset_at_unix: header_timestamp(
                headers,
                "anthropic-ratelimit-unified-7d-reset",
            ),
            anthropic_unified_7d_status: header_str(
                headers,
                "anthropic-ratelimit-unified-7d-status",
            ),
        }
    }

    /// Whether any recognized header carried a value.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Reported passive credits balance (currently from `x-codex-credits-balance`),
    /// or `BalanceInfo::Unknown` when absent.
    pub fn balance(&self) -> BalanceInfo {
        match self.codex_credits_balance {
            Some(amount) => BalanceInfo::Reported {
                amount,
                currency: self.codex_credits_currency.clone(),
            },
            None => BalanceInfo::Unknown,
        }
    }

    /// Quota windows derived strictly from reported headers.
    pub fn windows(&self) -> Vec<QuotaWindow> {
        let mut windows = Vec::new();
        push_count_window(
            &mut windows,
            "requests",
            "Requests",
            QuotaUnit::Requests,
            self.limit_requests,
            self.remaining_requests,
            self.reset_requests_at_unix,
        );
        push_count_window(
            &mut windows,
            "tokens",
            "Tokens",
            QuotaUnit::Tokens,
            self.limit_tokens,
            self.remaining_tokens,
            self.reset_tokens_at_unix,
        );

        if let Some(used_percent) = self.codex_primary_used_percent {
            let window_secs = self
                .codex_primary_window_minutes
                .map(|minutes| minutes.saturating_mul(60));
            windows.push(percent_window(
                "codex_primary",
                codex_window_label("Primary", window_secs),
                used_percent,
                window_secs,
                self.codex_primary_reset_at_unix,
            ));
        }
        if let Some(used_percent) = self.codex_secondary_used_percent {
            let window_secs = self
                .codex_secondary_window_minutes
                .map(|minutes| minutes.saturating_mul(60));
            windows.push(percent_window(
                "codex_secondary",
                codex_window_label("Secondary", window_secs),
                used_percent,
                window_secs,
                self.codex_secondary_reset_at_unix,
            ));
        }

        push_count_window(
            &mut windows,
            "anthropic_requests",
            "Requests",
            QuotaUnit::Requests,
            self.anthropic_requests_limit,
            self.anthropic_requests_remaining,
            self.anthropic_requests_reset_at_unix,
        );
        push_count_window(
            &mut windows,
            "anthropic_input_tokens",
            "Input tokens",
            QuotaUnit::Tokens,
            self.anthropic_input_tokens_limit,
            self.anthropic_input_tokens_remaining,
            self.anthropic_input_tokens_reset_at_unix,
        );
        push_count_window(
            &mut windows,
            "anthropic_output_tokens",
            "Output tokens",
            QuotaUnit::Tokens,
            self.anthropic_output_tokens_limit,
            self.anthropic_output_tokens_remaining,
            self.anthropic_output_tokens_reset_at_unix,
        );
        push_count_window(
            &mut windows,
            "anthropic_tokens",
            "Tokens",
            QuotaUnit::Tokens,
            self.anthropic_tokens_limit,
            self.anthropic_tokens_remaining,
            self.anthropic_tokens_reset_at_unix,
        );

        if let Some(utilization) = self.anthropic_unified_5h_utilization {
            windows.push(percent_window(
                "anthropic_5h",
                "5h window".to_string(),
                utilization * 100.0,
                Some(SECS_PER_5H),
                self.anthropic_unified_5h_reset_at_unix,
            ));
        }
        if let Some(utilization) = self.anthropic_unified_7d_utilization {
            windows.push(percent_window(
                "anthropic_7d",
                "7d window".to_string(),
                utilization * 100.0,
                Some(SECS_PER_7D),
                self.anthropic_unified_7d_reset_at_unix,
            ));
        }

        windows
    }
}

/// Passive rate-limit or quota-error signal emitted by an HTTP provider client.
#[derive(Debug, Clone, PartialEq)]
pub struct PassiveQuotaSignal {
    /// HTTP status code of the response.
    pub status: u16,
    /// Parsed passive rate-limit / usage headers.
    pub headers: RateLimitHeaders,
    /// Wall-clock observation time in Unix seconds.
    pub observed_at_unix: i64,
    /// Optional bounded, non-secret detail code (for example
    /// `"subscription_sharing_usage_limit_exceeded"`).
    pub detail_code: Option<String>,
}

impl PassiveQuotaSignal {
    /// Project this signal into an [`AccountQuotaSnapshot`] suitable for
    /// [`AccountQuotaSnapshot::merge_passive`].
    pub fn to_snapshot(&self, preset: ProviderPreset) -> AccountQuotaSnapshot {
        let windows = self.headers.windows();
        let balance = self.headers.balance();
        let mut snapshot = AccountQuotaSnapshot::reported(preset, windows, balance);
        snapshot.captured_at_unix = self.observed_at_unix;

        let unified_rejected = [
            self.headers.anthropic_unified_5h_status.as_deref(),
            self.headers.anthropic_unified_7d_status.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|status| status.eq_ignore_ascii_case("rejected"));

        let is_available = if self.status == 402 || self.detail_code.is_some() || unified_rejected {
            Some(false)
        } else {
            None
        };
        if is_available == Some(false) && self.observed_at_unix > 0 {
            snapshot.refusal_captured_at_unix = Some(self.observed_at_unix);
        }
        let plan =
            (self.headers.codex_credits_unlimited == Some(true)).then(|| "unlimited".to_string());
        let meta = AccountQuotaMeta {
            plan,
            is_available,
            console_url: preset.console_url().map(str::to_string),
            detail_code: self.detail_code.clone(),
        };
        if !meta.is_empty() {
            snapshot.meta = Some(meta);
        }
        if snapshot.has_reported_data() {
            snapshot.source = Some(QuotaSource::PassiveHeaders);
        } else {
            snapshot.availability = QuotaAvailability::Unknown;
            snapshot.source = None;
        }
        snapshot
    }
}

/// Callback sink invoked by HTTP provider clients on passive quota signals.
pub type QuotaSignalSink = Arc<dyn Fn(PassiveQuotaSignal) + Send + Sync>;

/// Emit a [`PassiveQuotaSignal`] to `sink` if headers are non-empty or a
/// quota/rate-limit error occurred.
pub(crate) fn emit_passive_quota_signal(
    sink: Option<&QuotaSignalSink>,
    status: u16,
    headers: &HeaderMap,
    detail_code: Option<String>,
) {
    let Some(sink) = sink else {
        return;
    };
    let observed_at_unix = unix_timestamp();
    let parsed = RateLimitHeaders::from_headers_at(headers, observed_at_unix);
    let is_quota_error = matches!(status, 402 | 429) || detail_code.is_some();
    if parsed.is_empty() && !is_quota_error {
        return;
    }
    sink(PassiveQuotaSignal {
        status,
        headers: parsed,
        observed_at_unix,
        detail_code,
    });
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
        let headers = RateLimitHeaders::from_headers_at(headers, now_unix);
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

    /// Snapshot of header-derived windows; balance stays `Unknown` unless
    /// reported in passive headers.
    pub fn snapshot(&self) -> AccountQuotaSnapshot {
        let mut snapshot = AccountQuotaSnapshot::reported(
            self.preset,
            self.headers.windows(),
            self.headers.balance(),
        );
        snapshot.source = snapshot
            .has_reported_data()
            .then_some(QuotaSource::PassiveHeaders);
        snapshot
    }
}

fn push_count_window(
    windows: &mut Vec<QuotaWindow>,
    id: &str,
    label: &str,
    unit: QuotaUnit,
    limit: Option<u64>,
    remaining: Option<u64>,
    resets_at_unix: Option<i64>,
) {
    if limit.is_none() && remaining.is_none() && resets_at_unix.is_none() {
        return;
    }
    let mut window = QuotaWindow::new(id);
    window.label = Some(label.to_string());
    window.unit = unit;
    window.limit = limit.map(|value| value as f64);
    window.remaining = remaining.map(|value| value as f64);
    window.resets_at_unix = resets_at_unix;
    window.source = Some(QuotaSource::PassiveHeaders);
    if window.has_metric() {
        windows.push(window);
    }
}

fn percent_window(
    id: &str,
    label: String,
    used_percent: f64,
    window_secs: Option<u64>,
    resets_at_unix: Option<i64>,
) -> QuotaWindow {
    let mut window = QuotaWindow::new(id);
    window.label = Some(label);
    window.unit = QuotaUnit::Percent;
    window.limit = Some(100.0);
    window.used = Some(used_percent);
    window.remaining = Some((100.0 - used_percent).clamp(0.0, 100.0));
    window.window_secs = window_secs;
    window.resets_at_unix = resets_at_unix;
    window.source = Some(QuotaSource::PassiveHeaders);
    window
}

fn codex_window_label(prefix: &str, window_secs: Option<u64>) -> String {
    match window_secs {
        Some(secs) if secs >= 86_400 && secs.is_multiple_of(86_400) => {
            format!("{prefix} ({}d)", secs / 86_400)
        }
        Some(secs) if secs >= 3_600 && secs.is_multiple_of(3_600) => {
            format!("{prefix} ({}h)", secs / 3_600)
        }
        Some(secs) if secs >= 60 => format!("{prefix} ({}m)", secs / 60),
        _ => prefix.to_string(),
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

fn header_non_neg_f64(headers: &HeaderMap, name: &str) -> Option<f64> {
    header_str(headers, name)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn header_credits(headers: &HeaderMap, name: &str) -> (Option<f64>, Option<String>) {
    let Some(raw) = header_str(headers, name) else {
        return (None, None);
    };
    let (currency, numeric) = match raw.strip_prefix('$') {
        Some(rest) => (Some("USD".to_string()), rest.trim()),
        None => (None, raw.as_str()),
    };
    match numeric.parse::<f64>().ok().filter(|v| v.is_finite()) {
        Some(amount) => (Some(amount), currency),
        None => (None, None),
    }
}

fn header_bool(headers: &HeaderMap, name: &str) -> Option<bool> {
    let raw = header_str(headers, name)?;
    if raw.eq_ignore_ascii_case("true") || raw == "1" {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") || raw == "0" {
        Some(false)
    } else {
        None
    }
}

fn header_timestamp(headers: &HeaderMap, name: &str) -> Option<i64> {
    header_str(headers, name)
        .as_deref()
        .and_then(parse_timestamp_str)
}
