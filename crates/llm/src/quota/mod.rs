//! Honest quota/balance probing (ADR-0065 decision 6).
//!
//! Active presets (`opencode_go`, `openrouter`, `deepseek`) fetch a usage or
//! balance document. `commandcode` probes best-effort and degrades silently.
//! Passive presets (`opencode_zen`, `openai`, `chatgpt`, `vertex_gemini`,
//! `typesafe`) only track rate-limit headers and explicit cooldown hints.
//!
//! No adapter invents a zero balance or extrapolates subscription caps from
//! local token counts.

mod model;
mod parse;
mod passive;
mod probe;

pub use model::{
    AccountQuotaSnapshot, BalanceInfo, QuotaAvailability, QuotaUnit, QuotaWindow, unix_timestamp,
};
pub use parse::{
    CommandCodeUsage, parse_commandcode_usage, parse_deepseek_balance, parse_opencode_go_usage,
    parse_openrouter_credits,
};
pub use passive::{PassiveQuotaObservation, PassiveQuotaTracker, RateLimitHeaders};
pub use probe::{HttpQuotaProbe, QuotaProbe};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "http_tests.rs"]
mod http_tests;
