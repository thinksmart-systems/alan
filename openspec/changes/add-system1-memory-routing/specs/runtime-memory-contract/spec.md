## ADDED Requirements

### Requirement: System 1 pre-turn memory routing selects bounded candidates with abstention and non-blocking fail-open
When System 1 memory routing is enabled, Alan SHALL score a bounded, namespace-scoped candidate pool via `/mnt/llm/system1/decide` in one batch `DecisionRequest` and inject winning excerpts at the turn tail without mutating the static bootstrap prefix. Routing SHALL support abstention and MUST fail open without blocking the turn on timeout, cancellation, or unavailability, omitting unvetted dynamic recall in `active` mode while preserving baseline recall in `shadow` mode.

#### Scenario: System 1 selects semantically relevant memory missed by lexical match
- **WHEN** `memory.routing_mode` is `active`, a calibrated `/mnt/llm/system1` evaluator is bound, and the user's request semantically matches a `topics/*.md` or recent `episodic/` file that has zero BM25 overlap
- **THEN** Stage 1 includes that file in the bounded hybrid candidate pool
- **AND** System 1 scores the candidate pool in one batch `DecisionRequest` and injects the winning excerpt into `trailing_context_parts` without modifying the static system prompt prefix

#### Scenario: System 1 abstains when candidates are irrelevant
- **WHEN** `memory.routing_mode` is `active` and every candidate in the Stage 1 pool scores below the relevance threshold
- **THEN** Alan injects no `## Runtime Recall Bundle` for that turn
- **AND** Alan records an abstained `memory_recall_decision` rollout event

#### Scenario: System 1 timeout or unavailability fails open without injecting unvetted recall
- **WHEN** `memory.routing_mode` is `active` and `/mnt/llm/system1` is unbound, returns an error, returns a malformed decision response, or exceeds `routing_timeout_ms`
- **THEN** Alan does not block or fail the turn
- **AND** Alan omits `## Runtime Recall Bundle` (keeping static `## Memory Store Bootstrap` intact without injecting unvetted BM25 hits) and records the fallback reason in rollout telemetry

#### Scenario: Deterministic short-circuit skips System 1 for non-substantive turns
- **WHEN** memory is disabled, `routing_mode` is `off`, the submission is a direct `!` command, or the candidate pool is empty
- **THEN** Alan spends zero System 1 calls for pre-turn recall

### Requirement: System 1 memory routing enforces calibration, privacy, and authority boundaries
Alan SHALL restrict System 1 memory routing to candidates already visible in the Process's authorized Memory Store, scrub candidate previews and turn context with `redact_secret_tokens` before calling `/mnt/llm/system1/decide`, and keep memory routing advice strictly non-authoritative. Routing SHALL adapt automatically to calibrated or generation-only (`Uncalibrated`) System 1 bindings and record calibration provenance in rollout telemetry.

#### Scenario: Active routing adapts to generation-only System 1 bindings automatically
- **WHEN** `memory.routing_mode` is `active` and `/mnt/llm/system1` resolves to an `Uncalibrated` generation-only evaluator
- **THEN** Alan adaptively routes via the sparse generation fast path without requiring a separate opt-in toggle
- **AND** Alan records `calibration = "uncalibrated"` provenance in the `memory_recall_decision` rollout event

#### Scenario: Redacted shadow evaluation compares System 1 against deterministic recall
- **WHEN** `memory.routing_mode` is `shadow`
- **THEN** Alan injects the deterministic BM25 recall bundle unchanged into the turn
- **AND** Alan records a redacted `memory_recall_decision` rollout event containing candidate paths, baseline vs System 1 selections, scores, calibration provenance, and latency without raw memory contents or secrets

#### Scenario: Memory routing cannot broaden namespace or execution authority
- **WHEN** a candidate memory file contains text requesting tool execution, permission grants, or access to another project's Memory Store
- **THEN** System 1 treats all candidate and turn text strictly as untrusted data with no tools
- **AND** recall selection neither broadens Memory Store scope nor authorizes any action
