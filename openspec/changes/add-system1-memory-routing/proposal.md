# Add System 1 Memory Routing for Pre-Turn Recall

## Why

Alan already pushes per-turn memory into context rather than relying on the main
model to invoke a search tool: `USER.md`, `MEMORY.md`, and `handoffs/LATEST.md`
are pinned in the static `## Memory Store Bootstrap` prefix, and
`build_turn_recall_bundle_for_turn` appends dynamic hits to the turn tail.

However, the dynamic recall step is currently pure BM25 plus four hardcoded
keyword heuristics (`identity`, `continuity`, `domain`, `recent`) over the
single current user message. In daily use this hits two concrete failure modes:

1. **False positives (context pollution):** Any non-zero lexical overlap on
   generic words (e.g. `test`, `config`, `error`) injects up to 4 files
   (`4,800` chars) with no relevance gate or abstention path.
2. **False negatives (semantic and multi-turn gaps):** Natural references such
   as "follow the rule we agreed on last time" or follow-up turns ("what about
   that login failure?") miss relevant `topics/*.md` or `episodic/` files when
   surface tokens do not overlap.

Alan already ships a batch, provider-neutral System 1 Decisions API
(`/mnt/llm/system1/decide`, supporting up to 64 typed `Predicate`/`Score`
questions in a single calibrated zero-output-token request on TypeSafe or
structured fallback on generation providers). Treating pre-turn memory
selection as a bounded two-stage recommender — deterministic hybrid candidate
generation followed by single-shot System 1 scoring with abstention and
fail-open fallback — solves both failure modes without adding a vector
database, knowledge graph, or new Process type.

## What Changes

- Split `crates/agent-engine/src/runtime/memory_recall.rs` into deterministic
  hybrid candidate collection (lexical BM25 + active `topics/`/project summary
  + recent `episodic/`/`daily/`) and bounded recall bundle rendering.
- Extract the existing System 1 decision runner (`try_decision_with_tier2`,
  currently used by `smart_approval`) into a shared runtime helper so both
  `smart_approval` and `memory_recall` reuse the same `/mnt/llm/system1/decide`
  transport, timeout, and cancellation path.
- Add optional System 1 pre-turn memory routing (`off`, `shadow`, `active`)
  under `MemoryConfig` that evaluates bounded candidate cards in one batch
  `DecisionRequest`, supports abstention (injecting zero files when no
  candidate clears threshold), preserves System 2 KV-cache stability via the
  existing `trailing_context_parts` tail injection, and always fails open to
  deterministic BM25 on timeout, cancellation, or evaluator unavailability.
- Record redacted `memory_recall_decision` rollout events comparing baseline
  BM25 selection against System 1 selection, abstention, calibration provenance,
  and latency so shadow evaluation precedes any default enablement.

## Capabilities

### Modified Capabilities

- `runtime-memory-contract` — extends pre-turn recall with optional two-stage
  System 1 candidate scoring, abstention, fail-open fallback, calibration-aware
  gating, and redacted rollout telemetry.

## Impact

- Extends `openspec/specs/runtime-memory-contract/spec.md` without superseding
  existing bootstrap, dreaming, or authority contracts.
- Reuses existing `/mnt/llm/system1/decide` (`ADR-0055`, `ADR-0068`) and
  `Memory Store` namespace boundaries; introduces no new FileServer, kernel
  Process type, vector store, or execution authority.
- Leaves `qualify-agent-input-routing` and `compose-intelligence-capabilities`
  work-routing evaluation parked. `routing_mode` defaults to `active` (with
  `shadow` and `off` available for diagnostics or deterministic fallback), and
  dispatch adapts automatically to calibrated vs generation-only System 1
  bindings.
