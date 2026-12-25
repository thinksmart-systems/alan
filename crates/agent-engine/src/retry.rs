//! Retry logic with exponential backoff for LLM requests.

use std::time::Duration;

use tracing::debug;

const INITIAL_DELAY_MS: u64 = 200;
const BACKOFF_FACTOR: f64 = 2.0;
const MAX_BACKOFF_SECS: u64 = 30;

/// Default number of retries for LLM requests.
pub const DEFAULT_MAX_RETRIES: u32 = 3;

/// Calculate an exponential backoff delay with small jitter.
pub fn backoff_delay(attempt: u32) -> Duration {
    let exp = BACKOFF_FACTOR.powi(attempt.saturating_sub(1) as i32);
    let base_ms = (INITIAL_DELAY_MS as f64 * exp) as u64;
    let jitter: f64 = rand::random::<f64>() * 0.2 + 0.9;
    let delay_ms = (base_ms as f64 * jitter) as u64;
    let capped_delay = delay_ms.min(MAX_BACKOFF_SECS * 1000);

    debug!(attempt, delay_ms = capped_delay, "calculated backoff delay");
    Duration::from_millis(capped_delay)
}

/// Canonical namespace generation cause; never retains provider diagnostics.
#[derive(Debug)]
pub(crate) struct GenerationCause(&'static str);

impl GenerationCause {
    pub(crate) fn new(reason: &str) -> Self {
        let reason = alan_llm::safe_finish_reason(reason);
        Self(
            if reason.starts_with("stream_error:") || reason == "stream_error" {
                reason
            } else {
                "stream_error:unknown"
            },
        )
    }

    fn retryable(&self) -> bool {
        // Unknown, parse, and stochastic model finish glitches retain retry compatibility.
        !matches!(
            self.0,
            "stream_error:authentication"
                | "stream_error:bad_request"
                | "stream_error:context_length_exceeded"
                | "stream_error:credit_exhausted"
                | "stream_error:not_found"
                | "stream_error:payload_too_large"
                | "stream_error:unprocessable"
                | "stream_error:usage_limit"
                | "stream_error:http"
                | "stream_error:safety"
                | "stream_error:recitation"
                | "stream_error:blocklist"
                | "stream_error:prohibited_content"
                | "stream_error:spii"
                | "stream_error:image_safety"
        )
    }
}

impl std::fmt::Display for GenerationCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if matches!(
            self.0,
            "stream_error:payload_too_large" | "stream_error:context_length_exceeded"
        ) {
            write!(
                f,
                "llmfs generation failed: {} (request exceeds maximum payload size; run /compact to shrink conversation context and retry)",
                self.0
            )
        } else {
            write!(f, "llmfs generation failed: {}", self.0)
        }
    }
}

impl std::error::Error for GenerationCause {}

/// Retry only a classified generation failure or a transient transport failure.
pub fn is_retryable(error: &anyhow::Error) -> bool {
    if error.is::<crate::runtime::NamespaceOperationUncertainty>()
        || error.is::<crate::runtime::NamespaceDecisionFailure>()
        || error
            .chain()
            .any(|source| source.is::<alan_llm::ChatgptSubscriptionLimitError>())
    {
        return false;
    }
    if let Some(cause) = error.downcast_ref::<GenerationCause>() {
        return cause.retryable();
    }
    error.chain().any(|source| {
        source.is::<tokio::time::error::Elapsed>()
            || source.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::WouldBlock
                )
            })
    })
}

/// Extract a bounded `(duration, reason)` backoff window when `error` represents
/// HTTP 429 / transient rate-limit pressure from an LLM provider or MCP server.
pub(crate) fn rate_limit_backoff(error: &anyhow::Error) -> Option<(Duration, String)> {
    for source in error.chain() {
        if source.is::<alan_llm::ChatgptSubscriptionLimitError>() {
            return None;
        }
        if let Some(failure) = source.downcast_ref::<alan_llm::ProviderFailure>() {
            if failure.kind == alan_llm::ProviderFailureKind::RateLimited {
                let secs = failure.retry_after_secs.unwrap_or(MAX_BACKOFF_SECS).max(1);
                return Some((Duration::from_secs(secs), "provider_rate_limit".to_string()));
            }
            return None;
        }
        if let Some(cause) = source.downcast_ref::<GenerationCause>() {
            if cause.0 == "stream_error:rate_limit" {
                return Some((
                    Duration::from_secs(MAX_BACKOFF_SECS),
                    "llm_rate_limit".to_string(),
                ));
            }
            return None;
        }
    }

    for source in error.chain() {
        let lowered = source.to_string().to_ascii_lowercase();
        if lowered.contains("status 429")
            || lowered.contains("http 429")
            || lowered.contains("429 too many")
            || lowered.contains("too many requests")
            || lowered.contains("rate limit")
            || lowered.contains("rate_limit")
        {
            let secs = extract_retry_after_secs(&lowered)
                .unwrap_or(MAX_BACKOFF_SECS)
                .max(1);
            return Some((Duration::from_secs(secs), "http_429_rate_limit".to_string()));
        }
    }
    None
}

fn extract_retry_after_secs(lowered: &str) -> Option<u64> {
    let idx = lowered.find("retry-after")?;
    let rest = &lowered[idx + "retry-after".len()..];
    let digits: String = rest
        .chars()
        .skip_while(|ch| matches!(ch, ':' | '=' | ' ' | '\t'))
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    (!digits.is_empty()).then(|| digits.parse::<u64>().ok())?
}

#[cfg(test)]
#[path = "retry_tests.rs"]
mod tests;
