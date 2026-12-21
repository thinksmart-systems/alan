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

#[cfg(test)]
#[path = "retry_tests.rs"]
mod tests;
