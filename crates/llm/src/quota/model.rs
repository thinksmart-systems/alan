//! Honest quota/balance models (ADR-0065 decision 6).
//!
//! Every field is optional: an upstream that does not report a metric leaves
//! it `None`/`Unknown`. Adapters never fabricate zero balances or infer
//! subscription limits from local token counts.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::routing::ProviderPreset;

/// Wall-clock capture time in Unix seconds.
pub fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Confidence in the reported snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaAvailability {
    /// The upstream returned at least one usable window or balance.
    Reported,
    /// No usable upstream data; fields are `None`/`Unknown`, not zero.
    Unknown,
    /// The probe itself failed and degraded without blocking routing.
    Unavailable,
}

impl QuotaAvailability {
    /// Stable id for `/mnt/llm/accounts/<account>/quota`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reported => "reported",
            Self::Unknown => "unknown",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Unit of a quota window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaUnit {
    /// Token count.
    Tokens,
    /// Request count.
    Requests,
    /// Monetary amount.
    Currency,
    /// Fractional percentage.
    Percent,
    /// Upstream reported a window without a unit.
    Unspecified,
}

impl QuotaUnit {
    /// Stable id for quota JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tokens => "tokens",
            Self::Requests => "requests",
            Self::Currency => "currency",
            Self::Percent => "percent",
            Self::Unspecified => "unspecified",
        }
    }

    /// Parse common upstream unit spellings.
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "token" | "tokens" | "tok" => Self::Tokens,
            "request" | "requests" | "req" => Self::Requests,
            "usd" | "usdc" | "currency" | "money" | "credits" | "credit" => Self::Currency,
            "percent" | "percentage" | "%" => Self::Percent,
            _ => Self::Unspecified,
        }
    }
}

/// One reported usage/reset window.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    /// Stable window id (for example `weekly` or `5h`).
    pub id: String,
    /// Unit of the numeric fields.
    pub unit: QuotaUnit,
    /// Configured limit, when the upstream reports one.
    pub limit: Option<f64>,
    /// Consumed amount, when reported.
    pub used: Option<f64>,
    /// Remaining amount, exactly as reported (never synthesized).
    pub remaining: Option<f64>,
    /// Reset instant in Unix seconds, when reported.
    pub resets_at_unix: Option<i64>,
}

impl QuotaWindow {
    /// An empty window with only an id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            unit: QuotaUnit::Unspecified,
            limit: None,
            used: None,
            remaining: None,
            resets_at_unix: None,
        }
    }

    /// Remaining amount as reported, else derived from reported limit/used.
    ///
    /// Derivation is arithmetic over upstream-reported values only; it never
    /// invents a value when neither `remaining` nor both `limit`/`used` exist.
    pub fn remaining_or_derived(&self) -> Option<f64> {
        self.remaining.or(match (self.limit, self.used) {
            (Some(limit), Some(used)) => Some(limit - used),
            _ => None,
        })
    }

    /// Whether the upstream reported any numeric metric for this window.
    pub fn has_metric(&self) -> bool {
        self.limit.is_some() || self.used.is_some() || self.remaining.is_some()
    }
}

/// Monetary balance, distinguishing "no balance concept" from "not reported".
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BalanceInfo {
    /// The provider has no monetary balance concept (subscription-only).
    None,
    /// No upstream balance was reported; this is NOT zero.
    #[default]
    Unknown,
    /// An upstream-reported balance.
    Reported {
        amount: f64,
        currency: Option<String>,
    },
}

impl BalanceInfo {
    /// A reported balance with an explicit currency.
    pub fn reported(amount: f64, currency: impl Into<String>) -> Self {
        Self::Reported {
            amount,
            currency: Some(currency.into()),
        }
    }

    /// Reported amount, if any.
    pub fn amount(&self) -> Option<f64> {
        match self {
            Self::Reported { amount, .. } => Some(*amount),
            Self::None | Self::Unknown => None,
        }
    }

    /// Reported currency, if any.
    pub fn currency(&self) -> Option<&str> {
        match self {
            Self::Reported { currency, .. } => currency.as_deref(),
            Self::None | Self::Unknown => None,
        }
    }

    /// Whether a real upstream balance is present.
    pub const fn is_reported(&self) -> bool {
        matches!(self, Self::Reported { .. })
    }
}

/// A point-in-time quota snapshot for one account.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountQuotaSnapshot {
    /// Preset that produced the snapshot.
    pub preset: ProviderPreset,
    /// Capture time in Unix seconds.
    pub captured_at_unix: i64,
    /// Reported windows; empty when none were reported.
    pub windows: Vec<QuotaWindow>,
    /// Monetary balance or an honest absence marker.
    pub balance: BalanceInfo,
    /// Confidence in the snapshot.
    pub availability: QuotaAvailability,
}

impl AccountQuotaSnapshot {
    /// Honest empty snapshot: nothing reported, nothing invented.
    pub fn unknown(preset: ProviderPreset) -> Self {
        Self {
            preset,
            captured_at_unix: unix_timestamp(),
            windows: Vec::new(),
            balance: BalanceInfo::Unknown,
            availability: QuotaAvailability::Unknown,
        }
    }

    /// Snapshot for a probe that degraded because the upstream failed.
    pub fn unavailable(preset: ProviderPreset) -> Self {
        Self {
            availability: QuotaAvailability::Unavailable,
            ..Self::unknown(preset)
        }
    }

    /// Snapshot built from recognized upstream data.
    pub fn reported(
        preset: ProviderPreset,
        windows: Vec<QuotaWindow>,
        balance: BalanceInfo,
    ) -> Self {
        let availability = if windows.iter().any(QuotaWindow::has_metric) || balance.is_reported() {
            QuotaAvailability::Reported
        } else {
            QuotaAvailability::Unknown
        };
        Self {
            preset,
            captured_at_unix: unix_timestamp(),
            windows,
            balance,
            availability,
        }
    }

    /// Whether any upstream metric was reported.
    pub fn is_reported(&self) -> bool {
        self.availability == QuotaAvailability::Reported
    }

    /// Plain JSON projection with no secret material.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "preset": self.preset.as_str(),
            "captured_at_unix": self.captured_at_unix,
            "availability": self.availability.as_str(),
            "windows": self.windows.iter().map(|window| serde_json::json!({
                "id": window.id,
                "unit": window.unit.as_str(),
                "limit": window.limit,
                "used": window.used,
                "remaining": window.remaining,
                "resets_at_unix": window.resets_at_unix,
            })).collect::<Vec<_>>(),
            "balance": match &self.balance {
                BalanceInfo::None => serde_json::json!({"kind": "none"}),
                BalanceInfo::Unknown => serde_json::json!({"kind": "unknown"}),
                BalanceInfo::Reported { amount, currency } => {
                    serde_json::json!({"kind": "reported", "amount": amount, "currency": currency})
                }
            },
        })
    }
}
