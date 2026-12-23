# System 1 Memory Routing Design

## Context & Existing Guarantees

Alan's current pre-turn memory path already satisfies two critical invariants:

1. **KV-cache stability:** `## Memory Store Bootstrap` (`USER.md`, `MEMORY.md`,
   `handoffs/LATEST.md`) is cached statically in `prompt_cache.rs` for the
   session prefix, while `turn_recall_bundle` is appended ephemerally to
   `trailing_context_parts` as `Message::context(...)` in `turn_execution.rs`
   without mutating Tape or the system prompt prefix.
2. **Batch typed System 1 interface:** `alan_llm::DecisionRequest` accepts one
   untrusted JSON `state` (<= 1 MiB) and up to `MAX_DECISION_QUESTIONS = 64`
   typed questions (`Predicate`, `Choice`, `Score`) in a single request over
   `/mnt/llm/system1/decide`. On native calibrated endpoints (e.g. TypeSafe
   `/v1/systemone`), all questions evaluate in one zero-output-token pass
   (`CalibrationKind::Calibrated`). On generation-only bindings,
   `try_decision_with_tier2` falls back to structured JSON generation
   (`CalibrationKind::Uncalibrated`).

This change connects those two existing surfaces into a two-stage recommender
pipeline over pure-text Memory Stores.

## Architecture

### Shared System 1 Caller (Two Production Call Sites)

`smart_approval/tier2_fallback.rs` already owns bounded `/mnt/llm/system1/decide`
execution with `CancellationToken`, `deadline_ms`, provenance capture, and
generation-only fallback. Extract this helper to a shared module (e.g.
`crates/agent-engine/src/runtime/system1.rs`) used by both:

1. `crates/agent-engine/src/runtime/smart_approval.rs` (fail-closed to human)
2. `crates/agent-engine/src/runtime/memory_recall.rs` (fail-open to BM25)

No new FileServer, aP envelope, or background daemon is introduced.

### Three-Stage Pre-Turn Recall Pipeline

#### Stage 0: Deterministic Short-Circuit (0 ms, 0 LLM cost)

Skip System 1 evaluation immediately and fall back to existing deterministic
recall (or empty recall) when any of the following hold:

- `memory.enabled == false` or `memory.routing_mode == Off`
- `/mnt/llm/system1` is unbound or unavailable in the Process namespace
- User input is empty or a direct `!` shell command override
- User input is a trivial short acknowledgement with no substantive query terms
  and no continuity/reference signal
- Stage 1 produces zero candidates

#### Stage 1: Deterministic Hybrid Candidate Pool

Refactor `memory_recall.rs` to separate candidate gathering from final bundle
formatting. Assemble a bounded pool of at most `max_routing_candidates`
(configurable via `MemoryConfig.max_routing_candidates`, default `48`, clamped
to `1..=64` to match `alan_llm::MAX_DECISION_QUESTIONS`) deduplicated candidates
from the Process's authorized Memory Store (excluding files already injected
verbatim in `## Memory Store Bootstrap`), allocated proportionally across three
channels with spillover (when any channel has fewer files than its quota,
remaining slots spill over to the other channels up to `max_routing_candidates`):

1. **Lexical channel (~35% quota):** Top BM25-ranked files over the current query.
2. **Topic / project channel (~45% quota):** Most recently updated eligible
   `topics/*.md` and active project summary files, regardless of BM25 score, so
   semantically relevant notes without lexical overlap can enter Stage 2.
3. **Recency channel (~20% quota):** Most recent `episodic/` and `daily/` entries.

Every candidate is validated with `path_is_safe_recall_file`, scrubbed with
`redact_secret_tokens`, and represented as a compact card:

```json
{
  "id": "c0",
  "path": "topics/vertex-oauth.md",
  "kind": "topic",
  "bm25_rank": 2,
  "preview": "<= 280 chars scrubbed title + match excerpt or leading summary"
}
```

Keeping previews <= 280 chars bounds the serialized `state` payload to a few
kilobytes (well below the 1 MiB `DecisionRequest` cap) and keeps System 1
prompt encoding fast.

#### Stage 2: Single-Shot System 1 Batch Scoring

Construct one `DecisionRequest`:

- `state`: untrusted JSON containing:
  - `user_request`: bounded current user input text
  - `recent_turns`: bounded compact summary of the last 1–2 user/assistant
    exchanges from `state.machine.messages()` (scrubbed, truncated)
  - `candidates`: array of Stage 1 candidate cards
- `questions`: one `DecisionQuestion::Score` per candidate `c0..ck` with three
  levels:
  - `irrelevant` (`score: 0.0`) — unrelated or redundant with current turn
  - `helpful` (`score: 0.5`) — useful background context
  - `essential` (`score: 1.0`) — directly needed to answer accurately or avoid
    repeating prior mistakes

Why per-candidate `Score` instead of `Choice`:

- Memory selection is multi-label (`0..=MAX_RECALL_FILES`), not mutually
  exclusive single-choice.
- Every candidate receives an independent `expected_score` in `[0.0, 1.0]`,
  enabling natural **abstention**: if no candidate meets the threshold (eval-calibrated
  at `>= 0.65`), System 1 selects zero files and injects nothing.

#### Sparse Generation Fast Path for Generation-Only (`Uncalibrated`) Bindings

When `/mnt/llm/system1` resolves to a generation-only model (`advertises_generation_only() == true`)
rather than a native zero-output-token Decisions endpoint, emitting 48 full
probability-distribution objects (~2,500 output tokens) inflates latency to 20–30s.
Instead, `system1_routing.rs` sends only the compact `state` JSON (~12 KB) with a
strict sparse selection schema (`{"selected":[{"id":"c0","score":0.95}]}`, at most 4
items, `max_tokens = 256`), decodes and validates the selected IDs back into a
standard `CalibrationKind::Uncalibrated` `DecisionResponse` (omitted candidates score
`0.0`), and uses a `10_000` ms (`10s`) default timeout when `routing_timeout_ms` is
left at the calibrated default (`1_200` ms).

#### Timeout, Cancellation, and Calibration Policy

- **Fail-open without context pollution on latency/error:** Memory routing is advisory
  and sits on the turn TTFT path. Enforce a bounded per-turn timeout (`routing_timeout_ms`,
  default `1200` ms for native calibrated endpoints and `10000` ms default for
  generation-only sparse routing; explicit overrides are always honored) linked
  to the turn `CancellationToken`. On timeout, transport error, or malformed
  response, never block or fail the turn: in `active` mode, omit `## Runtime Recall Bundle`
  (prefer empty over unvetted BM25 noise while keeping static `## Memory Store Bootstrap`
  intact); in `shadow` mode, keep deterministic BM25 unchanged.
- **Calibration awareness:** Native calibrated evaluators
  (`CalibrationKind::Calibrated`, e.g. TypeSafe `/v1/systemone`) incur zero
  output tokens and provide calibrated probabilities. Generation-only fallback
  (`CalibrationKind::Uncalibrated`) adds generation latency and output tokens,
  so `active` mode requires either a calibrated evaluator or an explicit
  `allow_uncalibrated_routing = true` opt-in; otherwise `active` mode omits
  dynamic recall (`fallback_reason = "uncalibrated_evaluator"`).

#### Stage 3: Tail Injection & Redacted Telemetry

- In `shadow` mode: run System 1 evaluation (bounded by timeout), inject the
  existing deterministic BM25 bundle into `trailing_context_parts`, and log the
  comparison in rollout telemetry.
- In `active` mode: sort candidates meeting the score threshold by
  `(expected_score DESC, bm25_rank ASC, recency DESC)`, take up to
  `MAX_RECALL_FILES` (`4`), read their full bounded excerpts (`<= 1,200` chars,
  `redact_secret_tokens`), and render `## Runtime Recall Bundle` into
  `trailing_context_parts`. If System 1 abstains (0 candidates above
  threshold), omit `## Runtime Recall Bundle` for the turn.
- Record a redacted `memory_recall_decision` rollout event containing only
  metadata (mode, candidate count, BM25 paths, System 1 selected paths and
  scores, `abstained`, `calibration`, `provider`, `model`, `latency_ms`, and
  `fallback_reason`) — never raw memory excerpts or user text.

## Configuration

Extend `MemoryConfig` in `crates/agent-engine/src/config.rs` with backward-compatible
serde defaults:

- `routing_mode: MemoryRoutingMode` (`off` [default], `shadow`, `active`)
- `routing_timeout_ms: u64` (default `1200`, clamped to bounded range `100..=10000`)
- `max_routing_candidates: usize` (default `48`, clamped to `1..=64`)
- `allow_uncalibrated_routing: bool` (default `false`)

## Security, Privacy & Authority Invariants

- System 1 only evaluates candidates already authorized within the Agent
  Process's mounted Memory Store; it cannot discover, request, or broaden Host
  Mounts or cross-project memory.
- All text placed in `DecisionRequest.state` is scrubbed with
  `redact_secret_tokens` and marked as untrusted data; System 1 has no tools
  and cannot mutate files or authorize actions.
- Recall output remains advisory context; it never grants execution permissions
  or overrides explicit policy.

## Non-Goals

- Adding a vector database, embedding pipeline, or knowledge graph.
- Modifying `## Memory Store Bootstrap` static prefix caching.
- Reactivating `qualify-agent-input-routing` or `compose-intelligence-capabilities`
  work-routing evaluation.
- Switching `routing_mode` to `active` by default before shadow qualification
  evidence demonstrates lower noise and higher recall accuracy within TTFT
  budget.
