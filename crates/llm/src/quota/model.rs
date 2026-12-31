//! Honest quota/balance models (ADR-0065 decision 6).
//!
//! Every field is optional: an upstream that does not report a metric leaves
//! it `None`/`Unknown`. Adapters never fabricate zero balances or infer
//! subscription limits from local token counts.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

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
    /// The upstream returned at least one usable window, balance, or spend figure.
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

    /// Parse a serialized availability id.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "reported" => Some(Self::Reported),
            "unknown" => Some(Self::Unknown),
            "unavailable" => Some(Self::Unavailable),
            _ => None,
        }
    }
}

/// Origin of a quota snapshot or individual window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaSource {
    /// Actively probed from an upstream usage, billing, or credits endpoint.
    ActiveApi,
    /// Passively observed from HTTP response headers.
    PassiveHeaders,
    /// Provider or credential mode does not expose a quota API.
    Unsupported,
}

impl QuotaSource {
    /// Stable id for quota JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ActiveApi => "active_api",
            Self::PassiveHeaders => "passive_headers",
            Self::Unsupported => "unsupported",
        }
    }

    /// Parse a serialized source id.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "active_api" | "active" => Some(Self::ActiveApi),
            "passive_headers" | "passive" => Some(Self::PassiveHeaders),
            "unsupported" => Some(Self::Unsupported),
            _ => None,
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

/// Scope of one structured monetary balance breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalanceScope {
    /// Account-wide balance (for example OpenRouter credits or DeepSeek balance).
    Account,
    /// API-key-scoped budget or cap (for example OpenRouter `/api/v1/key`).
    ApiKey,
}

impl BalanceScope {
    /// Stable id for quota JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::ApiKey => "api_key",
        }
    }

    /// Parse a serialized balance scope id.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "account" => Some(Self::Account),
            "api_key" | "apikey" | "key" => Some(Self::ApiKey),
            _ => None,
        }
    }
}

/// Structured monetary balance or credit budget breakdown.
#[derive(Debug, Clone, PartialEq)]
pub struct BalanceBreakdown {
    /// Account-wide or API-key-scoped balance.
    pub scope: BalanceScope,
    /// Currency code (for example `"USD"` or `"CNY"`), or empty if unspecified.
    pub currency: String,
    /// Remaining amount, when reported or directly derived from upstream limit/used.
    pub remaining: Option<f64>,
    /// Total allowance or credit cap, when reported.
    pub limit: Option<f64>,
    /// Consumed amount, when reported.
    pub used: Option<f64>,
    /// Granted / bonus / free credit portion, when reported.
    pub granted: Option<f64>,
    /// Purchased / topped-up / cash credit portion, when reported.
    pub topped_up: Option<f64>,
    /// Reset instant in Unix seconds, when reported.
    pub resets_at_unix: Option<i64>,
    /// Reset period label (for example `"daily"`, `"weekly"`, `"monthly"`).
    pub reset_period: Option<String>,
}

impl BalanceBreakdown {
    /// Construct an empty breakdown for a scope and currency.
    pub fn new(scope: BalanceScope, currency: impl Into<String>) -> Self {
        Self {
            scope,
            currency: currency.into(),
            remaining: None,
            limit: None,
            used: None,
            granted: None,
            topped_up: None,
            resets_at_unix: None,
            reset_period: None,
        }
    }

    /// Whether any numeric metric was reported on this breakdown.
    pub fn has_metric(&self) -> bool {
        self.remaining.is_some()
            || self.limit.is_some()
            || self.used.is_some()
            || self.granted.is_some()
            || self.topped_up.is_some()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("scope".into(), Value::String(self.scope.as_str().into()));
        obj.insert("currency".into(), Value::String(self.currency.clone()));
        insert_opt_f64(&mut obj, "remaining", self.remaining);
        insert_opt_f64(&mut obj, "limit", self.limit);
        insert_opt_f64(&mut obj, "used", self.used);
        insert_opt_f64(&mut obj, "granted", self.granted);
        insert_opt_f64(&mut obj, "topped_up", self.topped_up);
        if let Some(resets) = self.resets_at_unix {
            obj.insert("resets_at_unix".into(), json!(resets));
        }
        if let Some(period) = &self.reset_period {
            obj.insert("reset_period".into(), Value::String(period.clone()));
        }
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let scope = BalanceScope::from_name(value.get("scope")?.as_str()?)?;
        let currency = value
            .get("currency")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Some(Self {
            scope,
            currency,
            remaining: opt_f64(value, "remaining"),
            limit: opt_f64(value, "limit"),
            used: opt_f64(value, "used"),
            granted: opt_f64(value, "granted"),
            topped_up: opt_f64(value, "topped_up"),
            resets_at_unix: value.get("resets_at_unix").and_then(Value::as_i64),
            reset_period: value
                .get("reset_period")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

/// Upstream-reported monetary spend across standard windows.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportedSpend {
    /// Currency code (for example `"USD"`).
    pub currency: String,
    /// Spend for the current/trailing day, when reported.
    pub daily: Option<f64>,
    /// Spend for the current/trailing week, when reported.
    pub weekly: Option<f64>,
    /// Spend for the current/trailing month, when reported.
    pub monthly: Option<f64>,
    /// Cumulative or queried-range total spend, when reported.
    pub total: Option<f64>,
}

impl ReportedSpend {
    /// Whether any spend metric is populated.
    pub fn has_metric(&self) -> bool {
        self.daily.is_some()
            || self.weekly.is_some()
            || self.monthly.is_some()
            || self.total.is_some()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("currency".into(), Value::String(self.currency.clone()));
        insert_opt_f64(&mut obj, "daily", self.daily);
        insert_opt_f64(&mut obj, "weekly", self.weekly);
        insert_opt_f64(&mut obj, "monthly", self.monthly);
        insert_opt_f64(&mut obj, "total", self.total);
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let currency = value.get("currency")?.as_str()?.to_string();
        Some(Self {
            currency,
            daily: opt_f64(value, "daily"),
            weekly: opt_f64(value, "weekly"),
            monthly: opt_f64(value, "monthly"),
            total: opt_f64(value, "total"),
        })
    }
}

/// Strictly non-secret metadata associated with a quota snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountQuotaMeta {
    /// Plan or tier name (for example `"free"`, `"paid"`, `"pro"`).
    pub plan: Option<String>,
    /// Upstream billing availability indicator, when reported.
    pub is_available: Option<bool>,
    /// Official provider billing/usage dashboard URL.
    pub console_url: Option<String>,
    /// Bounded, non-secret status code (for example `"key_scope_only"`).
    pub detail_code: Option<String>,
}

impl AccountQuotaMeta {
    /// Whether all metadata fields are empty.
    pub fn is_empty(&self) -> bool {
        self.plan.is_none()
            && self.is_available.is_none()
            && self.console_url.is_none()
            && self.detail_code.is_none()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(plan) = &self.plan {
            obj.insert("plan".into(), Value::String(plan.clone()));
        }
        if let Some(available) = self.is_available {
            obj.insert("is_available".into(), Value::Bool(available));
        }
        if let Some(console_url) = &self.console_url {
            obj.insert("console_url".into(), Value::String(console_url.clone()));
        }
        if let Some(detail_code) = &self.detail_code {
            obj.insert("detail_code".into(), Value::String(detail_code.clone()));
        }
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let meta = Self {
            plan: obj.get("plan").and_then(Value::as_str).map(str::to_owned),
            is_available: obj.get("is_available").and_then(Value::as_bool),
            console_url: obj
                .get("console_url")
                .and_then(Value::as_str)
                .map(str::to_owned),
            detail_code: obj
                .get("detail_code")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        (!meta.is_empty()).then_some(meta)
    }
}

/// Aggregated local usage counters over one time window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTotals {
    /// Observed request count.
    pub requests: u64,
    /// Observed input/prompt tokens.
    pub input_tokens: u64,
    /// Observed output/completion tokens.
    pub output_tokens: u64,
    /// Observed cached prompt tokens.
    pub cached_tokens: u64,
    /// Sum of provider-reported turn costs in USD, when known.
    pub known_cost_usd: Option<f64>,
}

impl UsageTotals {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("requests".into(), json!(self.requests));
        obj.insert("input_tokens".into(), json!(self.input_tokens));
        obj.insert("output_tokens".into(), json!(self.output_tokens));
        obj.insert("cached_tokens".into(), json!(self.cached_tokens));
        insert_opt_f64(&mut obj, "known_cost_usd", self.known_cost_usd);
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            requests: obj.get("requests").and_then(Value::as_u64).unwrap_or(0),
            input_tokens: obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
            output_tokens: obj
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cached_tokens: obj
                .get("cached_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            known_cost_usd: opt_f64(value, "known_cost_usd"),
        })
    }
}

/// Local-only usage ledger summary attached for operator visibility.
///
/// Local counters never synthesize upstream quota limits or change
/// [`QuotaAvailability`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalUsageSummary {
    /// Usage recorded today.
    pub today: UsageTotals,
    /// Usage recorded over the trailing 7 days.
    pub last_7d: UsageTotals,
    /// Usage recorded over the trailing 30 days.
    pub last_30d: UsageTotals,
    /// Last ledger update timestamp in Unix seconds.
    pub updated_at_unix: i64,
}

impl LocalUsageSummary {
    fn to_json(&self) -> Value {
        json!({
            "today": self.today.to_json(),
            "last_7d": self.last_7d.to_json(),
            "last_30d": self.last_30d.to_json(),
            "updated_at_unix": self.updated_at_unix,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            today: UsageTotals::from_json(obj.get("today")?)?,
            last_7d: UsageTotals::from_json(obj.get("last_7d")?)?,
            last_30d: UsageTotals::from_json(obj.get("last_30d")?)?,
            updated_at_unix: obj.get("updated_at_unix")?.as_i64()?,
        })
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
    /// Optional human-readable label (for example `"Rolling 5h"`).
    pub label: Option<String>,
    /// Optional window duration in seconds (for example `18_000` for 5h).
    pub window_secs: Option<u64>,
    /// Optional provenance of this window.
    pub source: Option<QuotaSource>,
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
            label: None,
            window_secs: None,
            source: None,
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

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("unit".into(), Value::String(self.unit.as_str().into()));
        obj.insert("limit".into(), json!(self.limit));
        obj.insert("used".into(), json!(self.used));
        obj.insert("remaining".into(), json!(self.remaining));
        obj.insert("resets_at_unix".into(), json!(self.resets_at_unix));
        if let Some(label) = &self.label {
            obj.insert("label".into(), Value::String(label.clone()));
        }
        if let Some(window_secs) = self.window_secs {
            obj.insert("window_secs".into(), json!(window_secs));
        }
        if let Some(source) = self.source {
            obj.insert("source".into(), Value::String(source.as_str().into()));
        }
        Value::Object(obj)
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            unit: QuotaUnit::from_name(value.get("unit")?.as_str()?),
            limit: opt_f64(value, "limit"),
            used: opt_f64(value, "used"),
            remaining: opt_f64(value, "remaining"),
            resets_at_unix: value.get("resets_at_unix").and_then(Value::as_i64),
            label: value
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned),
            window_secs: value.get("window_secs").and_then(Value::as_u64),
            source: value
                .get("source")
                .and_then(Value::as_str)
                .and_then(QuotaSource::from_name),
        })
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
    /// Capture time of the most recent active probe in Unix seconds, preserved
    /// across subsequent passive-header observations so SWR freshness checks do
    /// not mistake passive headers for fresh billing data.
    pub active_captured_at_unix: Option<i64>,
    /// Capture time of the most recent passive refusal in Unix seconds,
    /// tracked separately from `captured_at_unix` so subsequent non-refusal
    /// header updates cannot make an older refusal appear newer than recovery.
    pub refusal_captured_at_unix: Option<i64>,
    /// Reported windows; empty when none were reported.
    pub windows: Vec<QuotaWindow>,
    /// Monetary balance or an honest absence marker.
    pub balance: BalanceInfo,
    /// Confidence in the snapshot.
    pub availability: QuotaAvailability,
    /// Provenance of the primary snapshot data.
    pub source: Option<QuotaSource>,
    /// Structured balance breakdowns (multi-currency and/or account + key scopes).
    pub balances: Vec<BalanceBreakdown>,
    /// Upstream-reported monetary spend totals.
    pub reported_spend: Option<ReportedSpend>,
    /// Strictly non-secret account quota metadata.
    pub meta: Option<AccountQuotaMeta>,
    /// Local-only usage ledger summary.
    pub local_usage: Option<LocalUsageSummary>,
}

impl AccountQuotaSnapshot {
    /// Honest empty snapshot: nothing reported, nothing invented.
    pub fn unknown(preset: ProviderPreset) -> Self {
        Self {
            preset,
            captured_at_unix: unix_timestamp(),
            active_captured_at_unix: None,
            refusal_captured_at_unix: None,
            windows: Vec::new(),
            balance: BalanceInfo::Unknown,
            availability: QuotaAvailability::Unknown,
            source: None,
            balances: Vec::new(),
            reported_spend: None,
            meta: None,
            local_usage: None,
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
            active_captured_at_unix: None,
            refusal_captured_at_unix: None,
            windows,
            balance,
            availability,
            source: None,
            balances: Vec::new(),
            reported_spend: None,
            meta: None,
            local_usage: None,
        }
    }

    /// Capture time of the most recent active probe in Unix seconds, when known.
    ///
    /// Falls back to [`Self::captured_at_unix`] for active-API snapshots that
    /// were created or deserialized without a separate `active_captured_at_unix`.
    pub fn effective_active_captured_at_unix(&self) -> Option<i64> {
        self.active_captured_at_unix.or_else(|| {
            (self.source == Some(QuotaSource::ActiveApi)).then_some(self.captured_at_unix)
        })
    }

    /// Whether any upstream quota metric, balance, breakdown, or spend was reported.
    pub fn has_reported_data(&self) -> bool {
        self.windows.iter().any(QuotaWindow::has_metric)
            || self.balance.is_reported()
            || self.balances.iter().any(BalanceBreakdown::has_metric)
            || self
                .reported_spend
                .as_ref()
                .is_some_and(ReportedSpend::has_metric)
    }

    /// Whether any upstream metric was reported.
    pub fn is_reported(&self) -> bool {
        self.availability == QuotaAvailability::Reported
    }

    /// Merge passive response-header observations into this snapshot.
    ///
    /// Upserts `PassiveHeaders` windows by `id` (pruning expired passive
    /// windows) while preserving `ActiveApi` windows, active `balance`,
    /// `balances`, `reported_spend`, `meta`, and `local_usage`. Updates
    /// `availability` honestly based on reported data.
    pub fn merge_passive(&mut self, passive: &AccountQuotaSnapshot) {
        let now = passive.captured_at_unix;
        self.windows.retain(|window| {
            window.source != Some(QuotaSource::PassiveHeaders)
                || window.resets_at_unix.is_none_or(|reset| reset > now)
        });

        let incoming_passive = passive
            .windows
            .iter()
            .filter(|window| {
                window.has_metric() && window.resets_at_unix.is_none_or(|reset| reset > now)
            })
            .cloned()
            .map(|mut window| {
                if window.source.is_none() {
                    window.source = Some(QuotaSource::PassiveHeaders);
                }
                window
            });

        for incoming in incoming_passive {
            if let Some(existing) = self.windows.iter_mut().find(|existing| {
                existing.source == Some(QuotaSource::PassiveHeaders) && existing.id == incoming.id
            }) {
                *existing = incoming;
            } else {
                self.windows.push(incoming);
            }
        }

        let has_active_source = self.source == Some(QuotaSource::ActiveApi);
        if passive.balance.is_reported()
            && ((!has_active_source && !self.balance.is_reported())
                || self.source == Some(QuotaSource::PassiveHeaders))
        {
            self.balance = passive.balance.clone();
        }

        if let Some(passive_meta) = &passive.meta
            && !passive_meta.is_empty()
        {
            let target = self.meta.get_or_insert_with(AccountQuotaMeta::default);
            if passive_meta.detail_code.is_some() {
                target.detail_code = passive_meta.detail_code.clone();
            }
            if target.plan.is_none() && passive_meta.plan.is_some() {
                target.plan = passive_meta.plan.clone();
            }
            if passive_meta.is_available == Some(false)
                || (target.is_available.is_none() && passive_meta.is_available.is_some())
            {
                target.is_available = passive_meta.is_available;
            }
            if target.console_url.is_none() && passive_meta.console_url.is_some() {
                target.console_url = passive_meta.console_url.clone();
            }
        }

        let passive_has_refusal = passive.refusal_captured_at_unix.is_some()
            || passive
                .meta
                .as_ref()
                .is_some_and(|meta| meta.is_available == Some(false) || meta.detail_code.is_some());
        if passive_has_refusal {
            let ts = passive
                .refusal_captured_at_unix
                .unwrap_or(passive.captured_at_unix);
            if ts > 0 {
                self.refusal_captured_at_unix = Some(
                    self.refusal_captured_at_unix
                        .map_or(ts, |prev| prev.max(ts)),
                );
            }
        }

        if has_active_source && self.active_captured_at_unix.is_none() {
            self.active_captured_at_unix = Some(self.captured_at_unix);
        }
        if passive.captured_at_unix > self.captured_at_unix {
            self.captured_at_unix = passive.captured_at_unix;
        }

        if self.has_reported_data() {
            self.availability = QuotaAvailability::Reported;
            if !has_active_source {
                self.source = Some(QuotaSource::PassiveHeaders);
            }
        } else {
            if self.availability == QuotaAvailability::Reported {
                self.availability = QuotaAvailability::Unknown;
            }
            if self.source == Some(QuotaSource::PassiveHeaders) {
                self.source = None;
            }
        }
    }

    /// Merge a fresh active probe snapshot into this snapshot.
    ///
    /// Replaces active fields while preserving still-fresh `PassiveHeaders`
    /// windows (dropping already-expired ones) and `local_usage`.
    pub fn merge_active(&mut self, fresh: AccountQuotaSnapshot) {
        let now = fresh.captured_at_unix;
        let preserved_passive: Vec<QuotaWindow> = self
            .windows
            .iter()
            .filter(|window| {
                window.source == Some(QuotaSource::PassiveHeaders)
                    && window.has_metric()
                    && window.resets_at_unix.is_none_or(|reset| reset > now)
            })
            .cloned()
            .collect();
        let preserved_local_usage = self.local_usage.take();

        let fresh_availability = fresh.availability;
        let fresh_has_data = fresh.has_reported_data();

        self.preset = fresh.preset;
        self.captured_at_unix = fresh.captured_at_unix;
        self.active_captured_at_unix = if fresh.source == Some(QuotaSource::ActiveApi) {
            Some(
                fresh
                    .active_captured_at_unix
                    .unwrap_or(fresh.captured_at_unix),
            )
        } else {
            fresh.active_captured_at_unix
        };
        self.refusal_captured_at_unix = fresh.refusal_captured_at_unix;
        self.windows = fresh.windows;
        for passive_window in preserved_passive {
            if !self.windows.iter().any(|existing| {
                existing.id == passive_window.id
                    && existing.source == Some(QuotaSource::PassiveHeaders)
            }) {
                self.windows.push(passive_window);
            }
        }
        self.balance = fresh.balance;
        self.balances = fresh.balances;
        self.reported_spend = fresh.reported_spend;
        self.meta = fresh.meta;
        self.local_usage = fresh.local_usage.or(preserved_local_usage);
        self.source = match fresh.source {
            Some(QuotaSource::ActiveApi) => Some(QuotaSource::ActiveApi),
            _ if !fresh_has_data && self.has_reported_data() => Some(QuotaSource::PassiveHeaders),
            other => other,
        };
        self.availability = if self.has_reported_data() {
            QuotaAvailability::Reported
        } else {
            fresh_availability
        };
    }

    /// Plain JSON projection with no secret material.
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("preset".into(), Value::String(self.preset.as_str().into()));
        obj.insert("captured_at_unix".into(), json!(self.captured_at_unix));
        if let Some(active_captured_at_unix) = self.active_captured_at_unix {
            obj.insert(
                "active_captured_at_unix".into(),
                json!(active_captured_at_unix),
            );
        }
        if let Some(refusal_captured_at_unix) = self.refusal_captured_at_unix {
            obj.insert(
                "refusal_captured_at_unix".into(),
                json!(refusal_captured_at_unix),
            );
        }
        obj.insert(
            "availability".into(),
            Value::String(self.availability.as_str().into()),
        );
        obj.insert(
            "windows".into(),
            Value::Array(self.windows.iter().map(QuotaWindow::to_json).collect()),
        );
        obj.insert(
            "balance".into(),
            match &self.balance {
                BalanceInfo::None => json!({"kind": "none"}),
                BalanceInfo::Unknown => json!({"kind": "unknown"}),
                BalanceInfo::Reported { amount, currency } => {
                    json!({"kind": "reported", "amount": amount, "currency": currency})
                }
            },
        );
        if let Some(source) = self.source {
            obj.insert("source".into(), Value::String(source.as_str().into()));
        }
        if !self.balances.is_empty() {
            obj.insert(
                "balances".into(),
                Value::Array(
                    self.balances
                        .iter()
                        .map(BalanceBreakdown::to_json)
                        .collect(),
                ),
            );
        }
        if let Some(spend) = &self.reported_spend {
            obj.insert("reported_spend".into(), spend.to_json());
        }
        if let Some(meta) = &self.meta
            && !meta.is_empty()
        {
            obj.insert("meta".into(), meta.to_json());
        }
        if let Some(local_usage) = &self.local_usage {
            obj.insert("local_usage".into(), local_usage.to_json());
        }
        Value::Object(obj)
    }

    /// Reconstruct a snapshot from [`Self::to_json`] output (accepting legacy
    /// JSON documents that predate the additive optional fields).
    pub fn from_json(value: &Value) -> Option<Self> {
        let preset = ProviderPreset::from_name(value.get("preset")?.as_str()?)?;
        let captured_at_unix = value.get("captured_at_unix")?.as_i64()?;
        let active_captured_at_unix = value.get("active_captured_at_unix").and_then(Value::as_i64);
        let refusal_captured_at_unix = value
            .get("refusal_captured_at_unix")
            .and_then(Value::as_i64)
            .filter(|&ts| ts > 0);
        let availability = QuotaAvailability::from_name(value.get("availability")?.as_str()?)?;
        let windows = value
            .get("windows")?
            .as_array()?
            .iter()
            .map(QuotaWindow::from_json)
            .collect::<Option<Vec<_>>>()?;
        let balance_val = value.get("balance")?;
        let balance = match balance_val.get("kind")?.as_str()? {
            "none" => BalanceInfo::None,
            "unknown" => BalanceInfo::Unknown,
            "reported" => BalanceInfo::Reported {
                amount: opt_f64(balance_val, "amount")?,
                currency: balance_val
                    .get("currency")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            _ => return None,
        };
        let source = value
            .get("source")
            .and_then(Value::as_str)
            .and_then(QuotaSource::from_name);
        let balances = value
            .get("balances")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(BalanceBreakdown::from_json)
                    .collect()
            })
            .unwrap_or_default();
        let reported_spend = value
            .get("reported_spend")
            .and_then(ReportedSpend::from_json);
        let meta = value.get("meta").and_then(AccountQuotaMeta::from_json);
        let local_usage = value
            .get("local_usage")
            .and_then(LocalUsageSummary::from_json);

        Some(Self {
            preset,
            captured_at_unix,
            active_captured_at_unix,
            refusal_captured_at_unix,
            windows,
            balance,
            availability,
            source,
            balances,
            reported_spend,
            meta,
            local_usage,
        })
    }
}

fn insert_opt_f64(obj: &mut Map<String, Value>, key: &str, value: Option<f64>) {
    if let Some(number) = value.filter(|v| v.is_finite()) {
        obj.insert(key.into(), json!(number));
    }
}

fn opt_f64(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}
