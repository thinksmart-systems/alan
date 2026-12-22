//! Memory and pre-turn System 1 memory routing configuration.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Pre-turn System 1 memory routing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRoutingMode {
    /// Disabled: use deterministic BM25 pre-turn recall only.
    #[default]
    Off,
    /// Diagnostic shadow mode: evaluate System 1 routing and record comparison, but inject BM25 recall.
    Shadow,
    /// Active mode: inject System 1-selected memory candidates with abstention and fail-open fallback.
    Active,
}

/// Default per-turn timeout in milliseconds for System 1 memory routing.
pub const DEFAULT_MEMORY_ROUTING_TIMEOUT_MS: u64 = 1_200;
/// Minimum effective per-turn timeout in milliseconds for System 1 memory routing.
pub const MIN_MEMORY_ROUTING_TIMEOUT_MS: u64 = 100;
/// Maximum effective per-turn timeout in milliseconds for System 1 memory routing.
pub const MAX_MEMORY_ROUTING_TIMEOUT_MS: u64 = 10_000;

/// Default Stage 1 candidate pool cap for System 1 memory routing.
pub const DEFAULT_MEMORY_ROUTING_MAX_CANDIDATES: usize = 48;
/// Minimum effective Stage 1 candidate pool cap for System 1 memory routing.
pub const MIN_MEMORY_ROUTING_MAX_CANDIDATES: usize = 1;
/// Maximum effective Stage 1 candidate pool cap for System 1 memory routing.
pub const MAX_MEMORY_ROUTING_MAX_CANDIDATES: usize = alan_llm::MAX_DECISION_QUESTIONS;

/// Memory configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub enabled: bool,
    pub store_dir: Option<PathBuf>,
    pub strict_store: bool,
    /// Local-timezone morning alignment brief time (`"HH:MM"`, default `"09:00"`, or `"off"`).
    #[serde(default = "default_memory_brief_time")]
    pub brief_time: String,
    /// Opt-in single-model blind A/B LLM judge for Dream reflection proposal gating
    /// (default `false` so daily dreaming stays zero-extra-cost deterministic).
    #[serde(default)]
    pub dream_llm_eval_judge: bool,
    /// Pre-turn System 1 memory routing mode (`off`, `shadow`, or `active`; default `off`).
    #[serde(default)]
    pub routing_mode: MemoryRoutingMode,
    /// Per-turn timeout in milliseconds for System 1 memory routing (default `1_200`).
    #[serde(default = "default_memory_routing_timeout_ms")]
    pub routing_timeout_ms: u64,
    /// Stage 1 candidate pool cap for System 1 memory routing (default `48`, clamped `1..=64`).
    #[serde(default = "default_memory_routing_max_candidates")]
    pub max_routing_candidates: usize,
    /// Opt-in to allow generation-only (`Uncalibrated`) System 1 evaluators in `active` routing
    /// (default `false`).
    #[serde(default)]
    pub allow_uncalibrated_routing: bool,
}

fn default_memory_brief_time() -> String {
    crate::runtime::DEFAULT_DREAM_BRIEF_TIME.to_string()
}

fn default_memory_routing_timeout_ms() -> u64 {
    DEFAULT_MEMORY_ROUTING_TIMEOUT_MS
}

fn default_memory_routing_max_candidates() -> usize {
    DEFAULT_MEMORY_ROUTING_MAX_CANDIDATES
}

impl MemoryConfig {
    /// Returns `routing_timeout_ms` clamped to `[MIN_MEMORY_ROUTING_TIMEOUT_MS, MAX_MEMORY_ROUTING_TIMEOUT_MS]`.
    pub fn effective_routing_timeout_ms(&self) -> u64 {
        self.routing_timeout_ms
            .clamp(MIN_MEMORY_ROUTING_TIMEOUT_MS, MAX_MEMORY_ROUTING_TIMEOUT_MS)
    }

    /// Returns `max_routing_candidates` clamped to `[MIN_MEMORY_ROUTING_MAX_CANDIDATES, MAX_MEMORY_ROUTING_MAX_CANDIDATES]`.
    pub fn effective_max_routing_candidates(&self) -> usize {
        self.max_routing_candidates.clamp(
            MIN_MEMORY_ROUTING_MAX_CANDIDATES,
            MAX_MEMORY_ROUTING_MAX_CANDIDATES,
        )
    }
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            store_dir: None,
            strict_store: true,
            brief_time: default_memory_brief_time(),
            dream_llm_eval_judge: false,
            routing_mode: MemoryRoutingMode::Off,
            routing_timeout_ms: default_memory_routing_timeout_ms(),
            max_routing_candidates: default_memory_routing_max_candidates(),
            allow_uncalibrated_routing: false,
        }
    }
}
