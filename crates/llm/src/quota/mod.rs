//! Honest quota/balance probing (ADR-0065 decision 6).
//!
//! Active presets (`opencode_go`, `openrouter`, `deepseek`) fetch a usage or
//! balance document. `commandcode` and `opencode_zen` probe best-effort and
//! degrade silently. Passive presets (`openai`, `chatgpt`, `vertex_gemini`,
//! `typesafe`) only track rate-limit headers and explicit cooldown hints.
//!
//! No adapter invents a zero balance or extrapolates subscription caps from
//! local token counts.

mod model;
mod parse;
mod passive;
mod probe;
mod time;

pub use model::{
    AccountQuotaMeta, AccountQuotaSnapshot, BalanceBreakdown, BalanceInfo, BalanceScope,
    LocalUsageSummary, QuotaAvailability, QuotaSource, QuotaUnit, QuotaWindow, ReportedSpend,
    UsageTotals, unix_timestamp,
};
pub use parse::{
    CommandCodeUsage, DeepSeekBalanceDetail, OpenCodeBillingStatus, OpenRouterKeyInfo,
    parse_anthropic_cost_report, parse_anthropic_cost_report_at, parse_commandcode_usage,
    parse_deepseek_balance, parse_deepseek_balance_detail, parse_moonshot_balance,
    parse_moonshot_balance_with_currency, parse_openai_org_costs, parse_openai_org_costs_at,
    parse_opencode_console_billing, parse_opencode_go_usage, parse_openrouter_credits,
    parse_openrouter_credits_detail, parse_openrouter_key, parse_siliconflow_user_info,
    parse_siliconflow_user_info_with_currency,
};
pub(crate) use passive::emit_passive_quota_signal;
pub use passive::{
    PassiveQuotaObservation, PassiveQuotaSignal, PassiveQuotaTracker, QuotaSignalSink,
    RateLimitHeaders,
};
pub use probe::{
    HttpQuotaProbe, QuotaProbe, QuotaProbeCredential, probe_anthropic_admin_costs,
    probe_custom_endpoint_quota, probe_openai_admin_costs,
};
pub use time::{
    format_rfc3339_utc, parse_duration_str, parse_reset_header_at, parse_timestamp_str,
    parse_timestamp_value,
};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "http_tests.rs"]
mod http_tests;

#[cfg(test)]
#[cfg(all(
    feature = "provider-openai",
    feature = "provider-anthropic-adapter",
    feature = "provider-openrouter",
    feature = "provider-vertex"
))]
#[path = "sink_http_tests.rs"]
mod sink_http_tests;
