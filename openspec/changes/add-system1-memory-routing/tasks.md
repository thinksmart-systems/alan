## 1. Shared System 1 Runner & Candidate Pool Refactor

- [ ] 1.1 Extract `try_decision_with_tier2` from `crates/agent-engine/src/runtime/smart_approval/tier2_fallback.rs` into a shared System 1 decision runner reused by both `smart_approval` and `memory_recall`.
- [ ] 1.2 Split `crates/agent-engine/src/runtime/memory_recall.rs` into deterministic hybrid candidate collection (`RecallCandidate` capped by configurable `max_routing_candidates` [default `48`, clamped `1..=64`], allocated proportionally across BM25 35% + `topics/`/project summary 45% + recent `episodic/`/`daily/` 20% with spillover) and final `## Runtime Recall Bundle` rendering while keeping existing deterministic recall behavior unchanged when routing is `off`.
- [ ] 1.3 Add `routing_mode` (`off` | `shadow` | `active`), `routing_timeout_ms`, `max_routing_candidates` (default `48`, clamped `1..=64`), and `allow_uncalibrated_routing` with backward-compatible defaults to `MemoryConfig` in `crates/agent-engine/src/config/memory.rs` (re-exported from `config.rs`).

## 2. System 1 Batch Scoring, Fail-Open Fallback & Telemetry

- [ ] 2.1 Implement single-shot batch `DecisionRequest` construction (per-candidate `DecisionQuestion::Score` over scrubbed `user_request`, compact `recent_turns`, and bounded candidate cards) and score-threshold selection with abstention.
- [ ] 2.2 Wire `off`, `shadow`, and `active` modes into `crates/agent-engine/src/runtime/transition/turn_execution.rs` with deterministic short-circuiting, strict timeout + `CancellationToken` fail-open fallback to BM25, and `CalibrationKind::Calibrated` gating.
- [ ] 2.3 Emit redacted `memory_recall_decision` rollout events recording baseline BM25 vs System 1 selection, abstention, calibration provenance, latency, and fallback reason.

## 3. Verification & Shadow Qualification

- [ ] 3.1 Add behavior-driven unit and integration tests using `alan-llm --features mock` covering: semantic recall missed by BM25, abstention (0 files injected), timeout/error/malformed fail-open fallback, `shadow` mode non-interference, `Uncalibrated` default gating, secret scrubbing, and KV-cache prefix stability.
- [ ] 3.2 Run `just openspec-check`, `just quality` / `just verify`, and `scripts/check-rust-source-size.sh` (ensuring `memory_recall.rs` stays within the `1,000`-line cap).
- [ ] 3.3 Collect shadow rollout telemetry on real daily-use sessions (or offline replay) to compare recall precision, noise reduction, abstention rate, and TTFT latency before proposing any default mode change.

## 4. PR Review & Archive Readiness

- [ ] 4.1 Open a focused PR with checked/unchecked commands, residual risk, and `Operated runtime:` declaration; pass CI and resolve review feedback.
- [ ] 4.2 After merge, sync verified deltas into `openspec/specs/runtime-memory-contract/spec.md` and archive `openspec/changes/add-system1-memory-routing/` to `openspec/changes/archive/YYYY-MM-DD-add-system1-memory-routing/`.
