//! Canonical JSON streaming event names and error-code helpers shared across
//! `alan -p --json`, `alan rpc`, and `alan ns submit|events --json`.

/// Canonical `type` tag for streamed assistant text deltas.
pub const EVENT_TEXT_DELTA: &str = "text_delta";
/// Canonical `type` tag for streamed reasoning/thinking deltas.
pub const EVENT_THINKING_DELTA: &str = "thinking_delta";
/// Canonical `type` tag when a tool action begins.
pub const EVENT_TOOL_START: &str = "tool_start";
/// Canonical `type` tag for incremental tool progress previews.
pub const EVENT_TOOL_PROGRESS: &str = "tool_progress";
/// Canonical `type` tag when a tool action reaches a terminal state.
pub const EVENT_TOOL_END: &str = "tool_end";
/// Canonical `type` tag when an Agent Process pauses for a blocking yield.
pub const EVENT_YIELD_REQUESTED: &str = "yield_requested";
/// Canonical `type` tag when a pending yield is resolved.
pub const EVENT_YIELD_RESOLVED: &str = "yield_resolved";
/// Canonical `type` tag when a turn completes, fails, yields, or is cancelled.
pub const EVENT_TURN_FINISHED: &str = "turn_finished";
/// Canonical `type` tag when the Agent Process reaches quiescence.
pub const EVENT_AGENT_SETTLED: &str = "agent_settled";
/// Canonical `type` tag for token/cost usage snapshots.
pub const EVENT_USAGE: &str = "usage";
/// Canonical `type` tag for structured stream error frames.
pub const EVENT_ERROR: &str = "error";

/// The 6 core canonical event types shared across every Alan JSON stream surface.
pub const CANONICAL_CORE_EVENT_TYPES: [&str; 6] = [
    EVENT_TEXT_DELTA,
    EVENT_TOOL_START,
    EVENT_TOOL_END,
    EVENT_YIELD_REQUESTED,
    EVENT_TURN_FINISHED,
    EVENT_ERROR,
];

/// Map a runtime stream error's `recoverable` flag to its canonical `error_code`.
pub const fn runtime_error_code(recoverable: bool) -> &'static str {
    if recoverable {
        "RUNTIME_RECOVERABLE_ERROR"
    } else {
        "RUNTIME_ERROR"
    }
}
