//! Consumption, budget, isolation, and per-turn telemetry projections.

use std::hash::{Hash, Hasher};

use alan_agent_protocol::{
    UiBudgetSnapshot, UiGenerationProvenance, UiModelBinding, UiModelCatalog, UiModelSnapshot,
    UiSystem1Calibration, UiSystem1Snapshot, UiUsageSnapshot,
};
use serde_json::Value;

use super::{ActionReceipt, BranchInfo, TapeFrame, TapeKind, selected_candidate};

/// Consumption figures from `machine/ui/usage`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage(UiUsageSnapshot);

// Private construction from JSON (or zero defaults) excludes NaN costs.
impl Eq for Usage {}

impl std::ops::Deref for Usage {
    type Target = UiUsageSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Usage {
    pub fn session_tokens(&self) -> u64 {
        self.session_input_tokens
            .saturating_add(self.session_output_tokens)
    }
}

pub fn parse_usage(bytes: &[u8]) -> Option<Usage> {
    let usage = Usage(serde_json::from_slice(bytes).ok()?);
    (usage.context_window > 0
        || usage.session_tokens() > 0
        || usage.input_tokens > 0
        || usage.output_tokens > 0
        || usage.cost_usd.is_some()
        || usage.session_cost_usd.is_some())
    .then_some(usage)
}

/// Caps from `machine/ui/budget`, kept separate from consumption.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub elapsed_secs: u64,
    pub max_secs: u64,
    pub tool_calls: u64,
    pub max_tool_calls: u64,
    pub model_calls: u64,
    pub max_model_calls: u64,
}

pub fn parse_budget(bytes: &[u8]) -> Option<Budget> {
    let snap = serde_json::from_slice::<UiBudgetSnapshot>(bytes).ok()?;
    let budget = Budget {
        elapsed_secs: snap.elapsed_secs,
        max_secs: snap.max_secs,
        tool_calls: snap.tool_calls,
        max_tool_calls: snap.max_tool_calls,
        model_calls: snap.model_calls,
        max_model_calls: snap.max_model_calls,
    };
    (budget.max_secs > 0
        || budget.elapsed_secs > 0
        || budget.tool_calls > 0
        || budget.max_tool_calls > 0
        || budget.model_calls > 0
        || budget.max_model_calls > 0)
        .then_some(budget)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IsolationBacking {
    Cow,
    GitWorktree,
    Shared,
    ReadOnly,
}

impl IsolationBacking {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cow => "CoW",
            Self::GitWorktree => "git-worktree",
            Self::Shared => "Shared",
            Self::ReadOnly => "RO",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "native_cow" | "cow" | "clonefile" | "ficlone" => Some(Self::Cow),
            "git_worktree" | "git-worktree" | "worktree" => Some(Self::GitWorktree),
            "shared" | "shared_queue" | "read_write" | "rw" => Some(Self::Shared),
            "ro" | "read_only" | "read-only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// Honest per-turn / session telemetry projected strictly from owner files.
#[derive(Clone, Debug, Default)]
pub struct TurnTelemetry {
    pub elapsed_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub turns: Option<u64>,
    pub tool_count: Option<u64>,
    pub isolation: Option<IsolationBacking>,
    pub executed_commands: Vec<String>,
}

impl PartialEq for TurnTelemetry {
    fn eq(&self, other: &Self) -> bool {
        self.elapsed_ms == other.elapsed_ms
            && self.input_tokens == other.input_tokens
            && self.output_tokens == other.output_tokens
            && self.cache_tokens == other.cache_tokens
            && self.cost_usd.map(f64::to_bits) == other.cost_usd.map(f64::to_bits)
            && self.turns == other.turns
            && self.tool_count == other.tool_count
            && self.isolation == other.isolation
            && self.executed_commands == other.executed_commands
    }
}

impl Eq for TurnTelemetry {}

impl Hash for TurnTelemetry {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.elapsed_ms.hash(state);
        self.input_tokens.hash(state);
        self.output_tokens.hash(state);
        self.cache_tokens.hash(state);
        self.cost_usd.map(f64::to_bits).hash(state);
        self.turns.hash(state);
        self.tool_count.hash(state);
        self.isolation.hash(state);
        self.executed_commands.hash(state);
    }
}

pub fn build_turn_telemetry(
    usage: Option<&Usage>,
    budget: Option<&Budget>,
    tape_frames: &[TapeFrame],
    actions: &[ActionReceipt],
    branches: &[BranchInfo],
    _grants: &[String],
) -> TurnTelemetry {
    let elapsed_ms = budget
        .filter(|b| b.elapsed_secs > 0)
        .and_then(|b| b.elapsed_secs.checked_mul(1000));
    // Per-turn fields never inherit session totals.
    let input_tokens = usage.map(|u| u.input_tokens).filter(|n| *n > 0);
    let output_tokens = usage.map(|u| u.output_tokens).filter(|n| *n > 0);
    let cache_tokens = usage.and_then(|u| u.cached_input_tokens).filter(|n| *n > 0);
    let cost_usd = usage.and_then(|u| u.cost_usd).filter(|c| *c > 0.0);

    let turn_count = tape_frames
        .iter()
        .filter(|f| f.kind == TapeKind::Input)
        .count() as u64;
    let turns = (turn_count > 0).then_some(turn_count);

    let tool_from_budget = budget.map(|b| b.tool_calls).filter(|&n| n > 0);
    let tool_from_actions = (!actions.is_empty()).then_some(actions.len() as u64);
    let tool_from_tape = {
        let count = tape_frames
            .iter()
            .filter(|f| f.kind == TapeKind::Tool)
            .count() as u64;
        (count > 0).then_some(count)
    };
    let tool_count = tool_from_budget.or(tool_from_actions).or(tool_from_tape);

    // A mount grant describes access, never the execution backing.
    let isolation = selected_candidate(branches).and_then(|b| b.backing_kind);

    let mut executed_commands = Vec::new();
    for frame in tape_frames {
        if frame.is_command {
            let cmd = frame.body.trim();
            if !cmd.is_empty() && !executed_commands.iter().any(|c| c == cmd) {
                executed_commands.push(cmd.to_string());
            }
        }
    }
    for action in actions {
        if let Some(cmd) = &action.command
            && !executed_commands.iter().any(|c| c == cmd)
        {
            executed_commands.push(cmd.clone());
        }
    }
    if executed_commands.len() > 16 {
        executed_commands.drain(..executed_commands.len() - 16);
    }

    TurnTelemetry {
        elapsed_ms,
        input_tokens,
        output_tokens,
        cache_tokens,
        cost_usd,
        turns,
        tool_count,
        isolation,
        executed_commands,
    }
}

pub fn compact_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn compact_secs(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60),
    }
}

pub fn compact_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        compact_secs(ms / 1_000)
    }
}

pub fn compact_cost(usd: f64) -> String {
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// One bounded routing/fallback/cooldown record from `/mnt/llm/events`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoutingEvent {
    pub kind: String,
    pub pool: Option<String>,
    pub account: Option<String>,
    pub model: Option<String>,
    pub reason: Option<String>,
    pub at_unix: i64,
}

impl RoutingEvent {
    pub fn is_attention(&self) -> bool {
        matches!(self.kind.as_str(), "fallback" | "cooldown")
    }
}

/// Live candidate cooldown state for a pool candidate from `/mnt/llm/pools/<pool>/status`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CandidateCooldown {
    pub account: String,
    pub model: String,
    pub remaining_secs: u64,
    pub kind: String,
}

/// Live routing pool status from `/mnt/llm/pools/<pool>/status`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolLiveStatus {
    pub pool: String,
    pub strategy: String,
    pub pin: Option<String>,
    pub sticky: Option<String>,
    pub primary_account: Option<String>,
    pub eligible: usize,
    pub total: usize,
    pub cooling: Vec<CandidateCooldown>,
}

impl PoolLiveStatus {
    /// Highest-priority eligible account from `/mnt/llm/pools/<pool>/status`
    /// `order[0]`, falling back to affinity metadata only when no eligible
    /// candidate remains.
    pub fn effective_account(&self) -> Option<&str> {
        self.primary_account
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.pin.as_deref().filter(|s| !s.trim().is_empty()))
            .or_else(|| self.sticky.as_deref().filter(|s| !s.trim().is_empty()))
    }
}

/// Live quota and cooldown snapshot for the focused session's active account
/// (or active routing pool candidate), read directly from `/mnt/llm/accounts/<id>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveAccountQuota {
    pub account_id: String,
    pub pool: Option<String>,
    pub quota: Value,
    pub cooldown: Option<Value>,
}

/// Resolve the active account ID (and optional pool name) from live model
/// bindings, pool statuses, and last generation provenance.
pub fn resolve_active_account(
    activity: super::Activity,
    active_model: Option<&UiModelBinding>,
    next_model: Option<&UiModelBinding>,
    last_generation: Option<&UiGenerationProvenance>,
    pool_statuses: &[PoolLiveStatus],
) -> Option<(String, Option<String>)> {
    let binding = if activity == super::Activity::Running {
        active_model.or(next_model)
    } else {
        next_model.or(active_model)
    };
    if let Some(binding) = binding {
        if binding.provider == "pool" {
            let pool_id = binding.profile.trim().trim_start_matches("pools/");
            if !pool_id.is_empty() {
                let status = pool_statuses
                    .iter()
                    .find(|p| p.pool == pool_id || p.pool == binding.profile);
                let candidate = status
                    .and_then(|p| p.primary_account.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        last_generation
                            .filter(|g| {
                                g.requested_pool
                                    .as_deref()
                                    .map(|p| p.trim_start_matches("pools/"))
                                    == Some(pool_id)
                            })
                            .map(|g| g.actual_account.as_str())
                            .filter(|s| !s.trim().is_empty())
                    })
                    .or_else(|| status.and_then(PoolLiveStatus::effective_account));
                return candidate.map(|acc| (acc.trim().to_string(), Some(pool_id.to_string())));
            }
        } else if !binding.profile.trim().is_empty() {
            return Some((binding.profile.trim().to_string(), None));
        }
    }
    last_generation
        .filter(|g| !g.actual_account.trim().is_empty())
        .map(|g| {
            let pool = g
                .requested_pool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| p.trim_start_matches("pools/").to_string());
            (g.actual_account.trim().to_string(), pool)
        })
}

pub fn parse_llm_events(bytes: &[u8], limit: usize) -> Vec<RoutingEvent> {
    let mut events = Vec::new();
    for line in String::from_utf8_lossy(bytes).lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(kind) = v.get("kind").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(kind, "selection" | "fallback" | "cooldown") {
            continue;
        }
        let str_opt = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        events.push(RoutingEvent {
            kind: kind.to_string(),
            pool: str_opt("pool"),
            account: str_opt("account"),
            model: str_opt("model"),
            reason: str_opt("reason"),
            at_unix: v.get("at_unix").and_then(Value::as_i64).unwrap_or(0),
        });
    }
    if events.len() > limit {
        events.drain(..events.len() - limit);
    }
    events
}

pub fn parse_pool_status(bytes: &[u8]) -> Option<PoolLiveStatus> {
    let v = serde_json::from_slice::<Value>(bytes).ok()?;
    let pool = v.get("pool").and_then(Value::as_str)?.to_string();
    let strategy = v
        .get("strategy")
        .and_then(Value::as_str)
        .unwrap_or("ordered")
        .to_string();
    let str_opt = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let candidates = v
        .get("candidates")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let order = v.get("order").and_then(Value::as_array);
    let eligible = order.map_or(0, Vec::len);
    let primary_account = order
        .and_then(|items| items.first())
        .and_then(|first| first.get("account"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut cooling = Vec::new();
    for c in candidates {
        if c.get("cooling").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let cd = c.get("cooldown");
        cooling.push(CandidateCooldown {
            account: c["account"].as_str().unwrap_or_default().to_string(),
            model: c["model"].as_str().unwrap_or_default().to_string(),
            remaining_secs: cd
                .and_then(|d| d.get("remaining_secs"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            kind: cd
                .and_then(|d| d.get("kind"))
                .and_then(Value::as_str)
                .unwrap_or("cooldown")
                .to_string(),
        });
    }
    Some(PoolLiveStatus {
        pool,
        strategy,
        pin: str_opt("pin"),
        sticky: str_opt("sticky"),
        primary_account,
        eligible,
        total: candidates.len(),
        cooling,
    })
}

pub type ParsedUiModels = (
    Option<UiModelBinding>,
    Option<UiModelBinding>,
    Option<UiGenerationProvenance>,
    Option<std::sync::Arc<UiModelCatalog>>,
);

pub fn parse_ui_models(bytes: &[u8], agent: &str) -> ParsedUiModels {
    serde_json::from_slice::<UiModelSnapshot>(bytes)
        .ok()
        .filter(|m| {
            m.known
                && m.is_valid()
                && m.process_path.strip_prefix("/proc/") == agent.strip_prefix("/agent/")
        })
        .map(|m| {
            (
                m.selected_next,
                m.active,
                m.last_generation,
                m.catalog.map(std::sync::Arc::new),
            )
        })
        .unwrap_or_default()
}

pub fn parse_system1(bytes: &[u8]) -> Option<UiSystem1Snapshot> {
    let snap = serde_json::from_slice::<UiSystem1Snapshot>(bytes).ok()?;
    let has_data = snap.allows > 0
        || snap.denies > 0
        || snap.escalations > 0
        || snap.budget_extensions > 0
        || snap.actual_account.is_some()
        || snap.evaluator_profile.is_some()
        || snap.calibration != UiSystem1Calibration::Unavailable;
    (snap.is_valid() && has_data).then_some(snap)
}

pub fn human_reason(raw: &str) -> String {
    match raw.trim() {
        "rate_limited" => "rate limited".into(),
        "credit_exhausted" => "credit exhausted".into(),
        "quota_window_exhausted" => "quota exhausted".into(),
        "auth_failed" => "auth failed".into(),
        "upstream_unavailable" | "server_error" => "provider unavailable".into(),
        "cooldown" => "primary cooling".into(),
        "disabled" => "primary unavailable".into(),
        "cross_model_fallback" => "cross-model fallback".into(),
        "candidate_failover" => "account failover".into(),
        "timed_out" | "timeout" => "timed out".into(),
        other => other.replace('_', " "),
    }
}

pub fn format_cooldown_brief(cooldown: &Value, now_unix: i64) -> Option<String> {
    if cooldown.is_null() {
        return None;
    }
    let body = cooldown.get("cooldown").unwrap_or(cooldown);
    let remaining = body
        .get("remaining_secs")
        .and_then(Value::as_u64)
        .or_else(|| {
            let until = body.get("until_unix").and_then(Value::as_i64)?;
            (until > now_unix).then_some((until - now_unix) as u64)
        })?;
    if remaining == 0 {
        return None;
    }
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .map(human_reason)
        .unwrap_or_else(|| "cooling".into());
    Some(format!("cooling {} ({kind})", compact_secs(remaining)))
}

pub fn fallback_badge_label(p: &UiGenerationProvenance) -> Option<String> {
    let reason = p.fallback_reason.as_deref().filter(|s| !s.is_empty())?;
    Some(format!("Fallback · {}", human_reason(reason)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_llm_events_pool_status_and_quota_cooldown_briefs() {
        let log = concat!(
            "{\"version\":1,\"kind\":\"quota\",\"account\":\"a\",\"at_unix\":1}\n",
            "{\"version\":1,\"kind\":\"cooldown\",\"pool\":\"fast\",\"account\":\"p1\",\"model\":\"m1\",\"reason\":\"rate_limited\",\"at_unix\":2}\n",
            "{\"version\":1,\"kind\":\"fallback\",\"pool\":\"fast\",\"account\":\"p2\",\"model\":\"m2\",\"reason\":\"cross_model_fallback\",\"at_unix\":3}\n",
            "{\"version\":1,\"kind\":\"selection\",\"pool\":\"fast\",\"account\":\"p2\",\"model\":\"m2\",\"at_unix\":4}\n",
        );
        let events = parse_llm_events(log.as_bytes(), 2);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "fallback");
        assert!(events[0].is_attention());
        assert_eq!(events[1].kind, "selection");
        assert!(!events[1].is_attention());

        let status = parse_pool_status(
            br#"{"version":1,"pool":"fast","strategy":"ordered","sticky":"p2","pin":null,"order":[{"account":"p2","model":"m2"}],"candidates":[{"account":"p1","model":"m1","cooling":true,"cooldown":{"kind":"rate_limited","remaining_secs":42}},{"account":"p2","model":"m2","cooling":false}]}"#,
        )
        .unwrap();
        assert_eq!(status.eligible, 1);
        assert_eq!(status.total, 2);
        assert_eq!(status.sticky.as_deref(), Some("p2"));
        assert_eq!(status.primary_account.as_deref(), Some("p2"));
        assert_eq!(status.cooling.len(), 1);
        assert_eq!(status.cooling[0].remaining_secs, 42);

        assert_eq!(
            crate::model::format_quota_brief(
                &json!({"balance":{"kind":"reported","amount":51.242,"currency":"USD"}}),
                100
            ),
            Some("$51.24 left".into())
        );
        assert_eq!(
            format_cooldown_brief(&json!({"kind":"rate_limited","until_unix":150}), 100),
            Some("cooling 50s (rate limited)".into())
        );
        assert_eq!(
            format_cooldown_brief(&json!({"kind":"rate_limited","until_unix":90}), 100),
            None
        );
    }
}
