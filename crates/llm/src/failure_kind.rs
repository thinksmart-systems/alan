//! Provider failure taxonomy separating retryable pre-stream failures from
//! fail-closed errors (ADR-0065 decision 7).
//!
//! Classification is authoritative only *before* stream bytes commit. Once an
//! adapter has emitted any stream chunk it must report
//! [`ProviderFailureKind::MidStreamError`], which is never retried.

use std::fmt;

use crate::ChatgptSubscriptionLimitKind;

/// Why a provider call failed, at routing granularity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderFailureKind {
    /// Account credit/balance is exhausted (`402`, `insufficient_quota`).
    CreditExhausted,
    /// A subscription usage window (daily/weekly/monthly) is exhausted.
    QuotaWindowExhausted,
    /// Upstream rate limit without an exhausted credit/quota window.
    RateLimited,
    /// Credential rejected or expired.
    AuthFailed,
    /// Upstream or transport unavailable (`5xx`, connect failure).
    UpstreamUnavailable,
    /// Malformed or unsupported request; retrying cannot help.
    BadRequest,
    /// Native decision response failed validation; fail closed.
    MalformedDecisionResponse,
    /// Caller cancelled; fail closed.
    Cancelled,
    /// Request or read timed out; pre-stream retry is not allowed here.
    TimedOut,
    /// Failure after stream output was committed; fail closed.
    MidStreamError,
}

impl ProviderFailureKind {
    /// Every kind in stable display order.
    pub const ALL: [Self; 10] = [
        Self::CreditExhausted,
        Self::QuotaWindowExhausted,
        Self::RateLimited,
        Self::AuthFailed,
        Self::UpstreamUnavailable,
        Self::BadRequest,
        Self::MalformedDecisionResponse,
        Self::Cancelled,
        Self::TimedOut,
        Self::MidStreamError,
    ];

    /// Stable id for `/mnt/llm/events` and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreditExhausted => "credit_exhausted",
            Self::QuotaWindowExhausted => "quota_window_exhausted",
            Self::RateLimited => "rate_limited",
            Self::AuthFailed => "auth_failed",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::BadRequest => "bad_request",
            Self::MalformedDecisionResponse => "malformed_decision_response",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::MidStreamError => "mid_stream_error",
        }
    }

    /// Whether a pre-stream routing layer may cool down and try another
    /// candidate for this kind.
    pub const fn is_retryable_pre_stream(self) -> bool {
        matches!(
            self,
            Self::CreditExhausted
                | Self::QuotaWindowExhausted
                | Self::RateLimited
                | Self::AuthFailed
                | Self::UpstreamUnavailable
        )
    }

    /// Whether this kind must terminate without retry or fallback.
    pub const fn is_fail_closed(self) -> bool {
        !self.is_retryable_pre_stream()
    }

    /// Classify an HTTP error status plus a (bounded, non-secret) response body.
    ///
    /// Callers must only use this before stream commit; after the first chunk
    /// they must report [`Self::MidStreamError`].
    pub fn classify_http(status: u16, body: &str) -> Self {
        match status {
            401 | 403 => Self::AuthFailed,
            402 => {
                if mentions(body, QUOTA_WINDOW_MARKERS) {
                    Self::QuotaWindowExhausted
                } else {
                    Self::CreditExhausted
                }
            }
            429 => {
                if mentions(body, &["insufficient_quota", "credit", "balance"]) {
                    Self::CreditExhausted
                } else if mentions(body, QUOTA_WINDOW_MARKERS) {
                    Self::QuotaWindowExhausted
                } else {
                    Self::RateLimited
                }
            }
            408 => Self::TimedOut,
            400 | 404 | 405 | 409 | 410 | 413 | 415 | 422 => Self::BadRequest,
            500..=599 => Self::UpstreamUnavailable,
            400..=499 => Self::BadRequest,
            _ => Self::UpstreamUnavailable,
        }
    }

    /// Map a stable `safe_failure_reason` string produced by stream guards.
    ///
    /// Returns `None` for non-failure finish reasons.
    pub fn from_safe_failure_reason(reason: &str) -> Option<Self> {
        Some(match reason {
            "stream_error:credit_exhausted" => Self::CreditExhausted,
            "stream_error:rate_limit" => Self::RateLimited,
            "stream_error:authentication" => Self::AuthFailed,
            "stream_error:usage_limit" => Self::QuotaWindowExhausted,
            "stream_error:unavailable" | "stream_error:connect" => Self::UpstreamUnavailable,
            "stream_error:timeout" => Self::TimedOut,
            "stream_error:bad_request"
            | "stream_error:context_length_exceeded"
            | "stream_error:not_found"
            | "stream_error:payload_too_large"
            | "stream_error:unprocessable"
            | "stream_error:http" => Self::BadRequest,
            "stream_error:closed"
            | "stream_error:body"
            | "stream_error:parse"
            | "stream_error"
            | "stream_error:malformed_function_call"
            | "stream_error:unexpected_tool_call" => Self::MidStreamError,
            "cancelled" => Self::Cancelled,
            "stream_error:safety"
            | "stream_error:recitation"
            | "stream_error:blocklist"
            | "stream_error:prohibited_content"
            | "stream_error:spii"
            | "stream_error:image_safety"
            | "stream_error:other"
            | "stream_error:unknown" => Self::BadRequest,
            _ => return None,
        })
    }
}

const QUOTA_WINDOW_MARKERS: &[&str] = &[
    "quota",
    "usage limit",
    "usage_limit",
    "weekly",
    "monthly",
    "window",
    "subscription",
    "limit reached",
];

const CONTEXT_OVERFLOW_MARKERS: &[&str] = &[
    "context_length_exceeded",
    "maximum context length",
    "context window",
    "too many tokens",
    "prompt is too long",
    "input is too long",
    "exceeds the context",
    "token limit",
    "request too large",
];

fn mentions(body: &str, needles: &[&str]) -> bool {
    let body = body.to_ascii_lowercase();
    needles.iter().any(|needle| body.contains(needle))
}

/// A classified provider failure, retained for cooldown and event emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailure {
    /// Routing-relevant failure kind.
    pub kind: ProviderFailureKind,
    /// HTTP status when the failure came from a response.
    pub http_status: Option<u16>,
    /// Upstream `retry-after` hint in whole seconds, when reported.
    pub retry_after_secs: Option<u64>,
    /// Whether the provider rejected the request specifically for exceeding the context window.
    pub context_length_exceeded: bool,
}

impl ProviderFailure {
    /// Classify a pre-stream HTTP error.
    pub fn from_http(status: u16, retry_after_secs: Option<u64>, body: &str) -> Self {
        let context_length_exceeded = status == 413
            || (matches!(status, 400 | 422) && mentions(body, CONTEXT_OVERFLOW_MARKERS));
        Self {
            kind: ProviderFailureKind::classify_http(status, body),
            http_status: Some(status),
            retry_after_secs,
            context_length_exceeded,
        }
    }

    pub(crate) fn from_response(response: &reqwest::Response) -> Self {
        let delay = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|header| header.to_str().ok())
            .and_then(parse_retry_after_secs);
        Self::from_http(response.status().as_u16(), delay, "")
    }

    pub(crate) fn check_response(response: &reqwest::Response) -> Result<(), Self> {
        if response.status().is_success() {
            Ok(())
        } else {
            Err(Self::from_response(response))
        }
    }

    /// Check an HTTP response and inspect a bounded error body snippet (without retaining it)
    /// to preserve context-overflow and quota/credit failure classifications.
    #[cfg(any(
        feature = "provider-openai",
        feature = "provider-vertex",
        feature = "provider-openrouter",
        feature = "provider-anthropic-adapter"
    ))]
    pub(crate) async fn check_response_with_body(
        mut response: reqwest::Response,
    ) -> Result<reqwest::Response, Self> {
        const MAX_ERROR_BODY_BYTES: usize = 4096;
        const ERROR_BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let delay = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|header| header.to_str().ok())
            .and_then(parse_retry_after_secs);
        let body = if matches!(status, 400 | 402 | 422 | 429) {
            let mut buf = Vec::new();
            let _ = tokio::time::timeout(ERROR_BODY_READ_TIMEOUT, async {
                while buf.len() < MAX_ERROR_BODY_BYTES {
                    match response.chunk().await {
                        Ok(Some(chunk)) => {
                            let remaining = MAX_ERROR_BODY_BYTES - buf.len();
                            buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            })
            .await;
            String::from_utf8_lossy(&buf).into_owned()
        } else {
            String::new()
        };
        drop(response);
        Err(Self::from_http(status, delay, &body))
    }

    /// Failure observed after stream bytes were committed.
    pub fn mid_stream(http_status: Option<u16>) -> Self {
        Self {
            kind: ProviderFailureKind::MidStreamError,
            http_status,
            retry_after_secs: None,
            context_length_exceeded: false,
        }
    }

    /// Failure from a stable `safe_failure_reason` string.
    pub fn from_safe_failure_reason(reason: &str) -> Option<Self> {
        ProviderFailureKind::from_safe_failure_reason(reason).map(|kind| Self {
            kind,
            http_status: None,
            retry_after_secs: None,
            context_length_exceeded: matches!(
                reason,
                "stream_error:context_length_exceeded" | "stream_error:payload_too_large"
            ),
        })
    }

    /// OpenAI subscription-sharing usage limits are exhausted quota windows.
    pub fn from_chatgpt_subscription_limit(kind: &ChatgptSubscriptionLimitKind) -> Self {
        match kind {
            ChatgptSubscriptionLimitKind::SharedUsageLimitExceeded
            | ChatgptSubscriptionLimitKind::WorkplaceIndividualUsageLimitExceeded => Self {
                kind: ProviderFailureKind::QuotaWindowExhausted,
                http_status: None,
                retry_after_secs: None,
                context_length_exceeded: false,
            },
        }
    }

    /// Whether pre-stream failover may try another candidate.
    pub const fn is_retryable_pre_stream(&self) -> bool {
        self.kind.is_retryable_pre_stream()
    }

    /// Whether the operation must terminate without retry or fallback.
    pub const fn is_fail_closed(&self) -> bool {
        self.kind.is_fail_closed()
    }
}

impl std::error::Error for ProviderFailure {}

impl fmt::Display for ProviderFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.as_str())?;
        if let Some(status) = self.http_status {
            write!(f, " (HTTP {status})")?;
        }
        if let Some(seconds) = self.retry_after_secs {
            write!(f, " retry-after={seconds}s")?;
        }
        Ok(())
    }
}

/// Parse an upstream `retry-after` value as whole seconds.
pub fn parse_retry_after_secs(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok()
}

#[cfg(test)]
#[path = "failure_kind_tests.rs"]
mod tests;
