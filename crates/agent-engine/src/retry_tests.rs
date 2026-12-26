use super::*;
use alan_ap::ErrorCode;

#[test]
fn uncertain_cleanup_wins_over_transient_cause_and_context() {
    let error = anyhow::Error::new(ErrorCode::Io)
        .context(GenerationCause::new("stream_error:unavailable"))
        .context(crate::runtime::NamespaceOperationUncertainty)
        .context("temporary stream connection failure");
    assert!(!is_retryable(&error));
}

#[test]
fn typed_permanent_cause_wins_over_transient_context() {
    for reason in [
        "stream_error:authentication",
        "stream_error:bad_request",
        "stream_error:not_found",
        "stream_error:payload_too_large",
        "stream_error:unprocessable",
        "stream_error:usage_limit",
        "stream_error:http",
        "stream_error:safety",
        "stream_error:recitation",
        "stream_error:blocklist",
        "stream_error:prohibited_content",
        "stream_error:spii",
        "stream_error:image_safety",
    ] {
        let error = anyhow::Error::new(ErrorCode::Io).context(GenerationCause::new(reason));
        if reason == "stream_error:payload_too_large" {
            let rendered = error.to_string();
            assert!(
                rendered.starts_with("llmfs generation failed: stream_error:payload_too_large"),
                "unexpected payload_too_large message: {rendered}"
            );
            assert!(
                rendered.contains("/compact"),
                "payload_too_large must include /compact hint: {rendered}"
            );
        } else {
            assert_eq!(
                error.to_string(),
                format!("llmfs generation failed: {reason}")
            );
        }
        let error = error.context("temporary stream connection failure");
        assert!(!is_retryable(&error), "{reason}");
        assert_eq!(error.downcast_ref::<ErrorCode>(), Some(&ErrorCode::Io));
        assert!(error.downcast_ref::<GenerationCause>().is_some());
    }
}

#[test]
fn typed_transient_and_compatibility_causes_keep_retry_behavior() {
    for reason in [
        "stream_error:rate_limit",
        "stream_error:unavailable",
        "stream_error:timeout",
        "stream_error:connect",
        "stream_error:body",
        "stream_error:closed",
        "stream_error:parse",
        "stream_error:unknown",
        "stream_error",
        "untrusted https://private.example",
        "stop",
    ] {
        let error = anyhow::Error::new(ErrorCode::Io).context(GenerationCause::new(reason));
        assert!(
            is_retryable(&error.context("invalid request context")),
            "{reason}"
        );
    }
    let cause = GenerationCause::new("untrusted https://private.example");
    assert_eq!(
        cause.to_string(),
        "llmfs generation failed: stream_error:unknown"
    );
}

#[test]
fn gemini_prompt_block_normalization_and_actual_retry_decision() {
    for (raw, normalized, retry) in [
        (
            "stream_error:prompt_blocked:safety",
            "stream_error:safety",
            false,
        ),
        (
            "stream_error:prompt_blocked:recitation",
            "stream_error:recitation",
            false,
        ),
        ("stream_error:safety", "stream_error:safety", false),
        ("stream_error:recitation", "stream_error:recitation", false),
        ("BLOCKLIST", "stream_error:blocklist", false),
        (
            "stream_error:prompt_blocked:blocklist",
            "stream_error:blocklist",
            false,
        ),
        (
            "PROHIBITED_CONTENT",
            "stream_error:prohibited_content",
            false,
        ),
        (
            "stream_error:prompt_blocked:prohibited_content",
            "stream_error:prohibited_content",
            false,
        ),
        ("SPII", "stream_error:spii", false),
        ("IMAGE_SAFETY", "stream_error:image_safety", false),
        (
            "MALFORMED_FUNCTION_CALL",
            "stream_error:malformed_function_call",
            true,
        ),
        (
            "UNEXPECTED_TOOL_CALL",
            "stream_error:unexpected_tool_call",
            true,
        ),
        ("OTHER", "stream_error:other", true),
        ("stream_error:timeout", "stream_error:timeout", true),
        ("stream_error:rate_limit", "stream_error:rate_limit", true),
        (
            "stream_error:prompt_blocked:new_reason",
            "stream_error:unknown",
            true,
        ),
        ("stream_error:unknown", "stream_error:unknown", true),
    ] {
        assert_eq!(alan_llm::safe_finish_reason(raw), normalized, "{raw}");
        let error = anyhow::Error::new(ErrorCode::Io).context(GenerationCause::new(raw));
        assert_eq!(
            is_retryable(&error.context("temporary stream connection")),
            retry,
            "{raw}"
        );
    }
}

#[test]
fn transient_transport_errors_need_a_typed_cause() {
    for kind in [
        std::io::ErrorKind::TimedOut,
        std::io::ErrorKind::ConnectionReset,
    ] {
        assert!(is_retryable(&anyhow::Error::new(std::io::Error::from(
            kind
        ))));
    }
    for reason in [
        "503 unavailable",
        "stream failure",
        "timeout",
        "connection reset",
        "llmfs generation request was rejected",
        "llmfs generation request was aborted",
        "unsupported llmfs event version 2",
        "permission denied during stream",
        "unauthorized",
        "invalid request",
        "content filtered",
        "ordinary failure",
        "429 subscription_sharing_usage_limit_exceeded",
        "429 subscription_sharing_workplace_individual_usage_limit_exceeded",
    ] {
        assert!(!is_retryable(&anyhow::anyhow!(reason)));
    }
    let limit_err = anyhow::Error::new(alan_llm::ChatgptSubscriptionLimitError {
        kind: alan_llm::ChatgptSubscriptionLimitKind::SharedUsageLimitExceeded,
    })
    .context("429 Too Many Requests");
    assert!(!is_retryable(&limit_err));
}

#[test]
fn decision_failures_are_terminal_even_when_wrapped() {
    use crate::runtime::NamespaceDecisionFailure;
    for outcome in [
        NamespaceDecisionFailure::BadRequest,
        NamespaceDecisionFailure::StreamTimeout,
    ] {
        let error = anyhow::Error::new(outcome).context("review dispatch");
        assert!(!super::is_retryable(&error));
    }
}

#[test]
fn rate_limit_backoff_classifies_429_and_arms_workstream_registry() {
    let pf_err = anyhow::Error::new(alan_llm::ProviderFailure {
        kind: alan_llm::ProviderFailureKind::RateLimited,
        http_status: Some(429),
        retry_after_secs: Some(45),
        context_length_exceeded: false,
    });
    let (dur, reason) = super::rate_limit_backoff(&pf_err).expect("provider rate limit");
    assert_eq!(dur, Duration::from_secs(45));
    assert_eq!(reason, "provider_rate_limit");

    let cause_err = anyhow::Error::new(GenerationCause::new("stream_error:rate_limit"));
    let (dur, reason) = super::rate_limit_backoff(&cause_err).expect("generation rate limit");
    assert_eq!(dur, Duration::from_secs(30));
    assert_eq!(reason, "llm_rate_limit");

    let mcp_err =
        anyhow::anyhow!("MCP HTTP server returned status 429 Too Many Requests (Retry-After: 18)")
            .context("MCP tools/call 'search' failed for server 'github'");
    let (dur, reason) = super::rate_limit_backoff(&mcp_err).expect("wrapped mcp 429");
    assert_eq!(dur, Duration::from_secs(18));
    assert_eq!(reason, "http_429_rate_limit");

    // Non-rate-limit failures must not arm backoff.
    for non_rl in [
        anyhow::Error::new(GenerationCause::new("stream_error:usage_limit")),
        anyhow::Error::new(GenerationCause::new("stream_error:credit_exhausted")),
        anyhow::Error::new(alan_llm::ChatgptSubscriptionLimitError {
            kind: alan_llm::ChatgptSubscriptionLimitKind::SharedUsageLimitExceeded,
        })
        .context("429 Too Many Requests"),
        anyhow::anyhow!("HTTP 500 internal server error"),
        anyhow::anyhow!("connection refused on 127.0.0.1:4290"),
        anyhow::anyhow!("parse error at src/main.rs:429"),
        anyhow::anyhow!("request req-429123 failed after 429 bytes"),
    ] {
        assert!(super::rate_limit_backoff(&non_rl).is_none(), "{non_rl:?}");
    }

    for rl_msg in [
        "upstream returned status 429",
        "HTTP 429 from gateway",
        "429 Too Many Requests",
        "Too Many Requests from MCP tool",
    ] {
        assert!(
            super::rate_limit_backoff(&anyhow::anyhow!(rl_msg)).is_some(),
            "expected backoff for `{rl_msg}`"
        );
    }

    // Arming the registry via the extracted backoff rejects subsequent background fan-out.
    let registry = crate::AsyncWorkstreamRegistry::new();
    let (dur, reason) = super::rate_limit_backoff(&mcp_err).expect("mcp 429");
    registry.record_rate_limit_backoff(dur, reason);
    let rejection = registry
        .check_launch_capacity(None)
        .expect_err("backoff must reject fan-out");
    assert_eq!(rejection.status(), "rate_limit_backoff");
}
