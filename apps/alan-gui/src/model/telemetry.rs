//! Consumption, budget, isolation, and per-turn telemetry projections.

use std::hash::{Hash, Hasher};

use alan_agent_protocol::{UiBudgetSnapshot, UiUsageSnapshot};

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
