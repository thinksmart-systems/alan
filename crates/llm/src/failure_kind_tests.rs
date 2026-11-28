use super::{ProviderFailure, ProviderFailureKind, parse_retry_after_secs};
use crate::ChatgptSubscriptionLimitKind;

#[test]
fn retryable_and_fail_closed_sets_are_exhaustive_and_disjoint() {
    for kind in ProviderFailureKind::ALL {
        assert_ne!(
            kind.is_retryable_pre_stream(),
            kind.is_fail_closed(),
            "{kind:?} must be exactly one of retryable or fail-closed"
        );
    }

    let retryable = [
        ProviderFailureKind::CreditExhausted,
        ProviderFailureKind::QuotaWindowExhausted,
        ProviderFailureKind::RateLimited,
        ProviderFailureKind::AuthFailed,
        ProviderFailureKind::UpstreamUnavailable,
    ];
    for kind in retryable {
        assert!(kind.is_retryable_pre_stream(), "{kind:?}");
    }

    let fail_closed = [
        ProviderFailureKind::BadRequest,
        ProviderFailureKind::MalformedDecisionResponse,
        ProviderFailureKind::Cancelled,
        ProviderFailureKind::TimedOut,
        ProviderFailureKind::MidStreamError,
    ];
    for kind in fail_closed {
        assert!(kind.is_fail_closed(), "{kind:?}");
    }

    assert_eq!(
        retryable.len() + fail_closed.len(),
        ProviderFailureKind::ALL.len()
    );
}

#[test]
fn http_statuses_classify_pre_stream_failures() {
    assert_eq!(
        ProviderFailureKind::classify_http(401, ""),
        ProviderFailureKind::AuthFailed
    );
    assert_eq!(
        ProviderFailureKind::classify_http(403, "forbidden"),
        ProviderFailureKind::AuthFailed
    );
    assert_eq!(
        ProviderFailureKind::classify_http(429, "slow down"),
        ProviderFailureKind::RateLimited
    );
    assert_eq!(
        ProviderFailureKind::classify_http(429, r#"{"error":{"code":"insufficient_quota"}}"#),
        ProviderFailureKind::CreditExhausted
    );
    assert_eq!(
        ProviderFailureKind::classify_http(402, "insufficient balance"),
        ProviderFailureKind::CreditExhausted
    );
    assert_eq!(
        ProviderFailureKind::classify_http(402, "weekly usage limit reached"),
        ProviderFailureKind::QuotaWindowExhausted
    );
    assert_eq!(
        ProviderFailureKind::classify_http(429, "quota window exhausted"),
        ProviderFailureKind::QuotaWindowExhausted
    );
    assert_eq!(
        ProviderFailureKind::classify_http(503, ""),
        ProviderFailureKind::UpstreamUnavailable
    );
    assert_eq!(
        ProviderFailureKind::classify_http(500, "boom"),
        ProviderFailureKind::UpstreamUnavailable
    );
}

#[test]
fn http_statuses_classify_fail_closed_failures() {
    for status in [400, 404, 405, 409, 410, 413, 415, 422, 418] {
        assert_eq!(
            ProviderFailureKind::classify_http(status, ""),
            ProviderFailureKind::BadRequest,
            "status {status}"
        );
    }
    assert_eq!(
        ProviderFailureKind::classify_http(408, ""),
        ProviderFailureKind::TimedOut
    );
}

#[test]
fn safe_failure_reasons_map_onto_the_taxonomy() {
    let cases = [
        ("stream_error:rate_limit", ProviderFailureKind::RateLimited),
        (
            "stream_error:authentication",
            ProviderFailureKind::AuthFailed,
        ),
        (
            "stream_error:usage_limit",
            ProviderFailureKind::QuotaWindowExhausted,
        ),
        (
            "stream_error:unavailable",
            ProviderFailureKind::UpstreamUnavailable,
        ),
        ("stream_error:timeout", ProviderFailureKind::TimedOut),
        ("stream_error:bad_request", ProviderFailureKind::BadRequest),
        ("stream_error:closed", ProviderFailureKind::MidStreamError),
        ("stream_error:parse", ProviderFailureKind::MidStreamError),
        ("cancelled", ProviderFailureKind::Cancelled),
    ];
    for (reason, expected) in cases {
        assert_eq!(
            ProviderFailureKind::from_safe_failure_reason(reason),
            Some(expected),
            "{reason}"
        );
    }
    assert_eq!(ProviderFailureKind::from_safe_failure_reason("stop"), None);
}

#[test]
fn provider_failure_retains_status_and_retry_hint() {
    let failure = ProviderFailure::from_http(429, Some(12), "rate limited");
    assert_eq!(failure.kind, ProviderFailureKind::RateLimited);
    assert_eq!(failure.http_status, Some(429));
    assert_eq!(failure.retry_after_secs, Some(12));
    assert!(failure.is_retryable_pre_stream());
    assert!(!failure.is_fail_closed());
    assert_eq!(
        failure.to_string(),
        "rate_limited (HTTP 429) retry-after=12s"
    );
}

#[test]
fn mid_stream_failure_fails_closed_regardless_of_status() {
    let failure = ProviderFailure::mid_stream(Some(429));
    assert_eq!(failure.kind, ProviderFailureKind::MidStreamError);
    assert!(failure.is_fail_closed());
    assert!(!failure.is_retryable_pre_stream());
}

#[test]
fn chatgpt_subscription_limits_are_exhausted_quota_windows() {
    for kind in [
        ChatgptSubscriptionLimitKind::SharedUsageLimitExceeded,
        ChatgptSubscriptionLimitKind::WorkplaceIndividualUsageLimitExceeded,
    ] {
        let failure = ProviderFailure::from_chatgpt_subscription_limit(&kind);
        assert_eq!(failure.kind, ProviderFailureKind::QuotaWindowExhausted);
        assert!(failure.is_retryable_pre_stream());
    }
}

#[test]
fn retry_after_parsing_rejects_non_seconds() {
    assert_eq!(parse_retry_after_secs("30"), Some(30));
    assert_eq!(parse_retry_after_secs(" 0 "), Some(0));
    assert_eq!(
        parse_retry_after_secs("Wed, 21 Oct 2015 07:28:00 GMT"),
        None
    );
    assert_eq!(parse_retry_after_secs("-1"), None);
}
