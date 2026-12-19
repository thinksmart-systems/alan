# Change: Add Dream Skill & Prompt Reflection Loop

## Why

Offline Memory Dreaming (`add-memory-dreaming`) already consolidates *factual knowledge* from finished rollouts into `MEMORY.md` and `topics/<slug>.md` and presents a low-friction Morning Brief. However, recurring *behavioral friction* — such as a user repeatedly correcting the same workflow mistake, a skill missing an edge-case guardrail, or repeated tool-failure loops across multiple sessions — still requires manual inspection and editing of skills or preferences.

With `rollout::decision_point_eval` (`Action` / `Failure` / `Claim` frame extraction) now in place, Alan can extend offline dreaming into a **proposal-only behavioral reflection loop** that surfaces evidence-backed skill and preference suggestions through the existing Morning Brief without silently mutating executable instructions or adding UI complexity.

## What Changes

- **Phase 1 (Read-Only Detection & Proposal Persistence)**:
  - Extend `DreamAnalysisPatch` with optional `reflections` candidates (`DreamAnalyzedReflection`).
  - Add `memory_dream::reflection` (`ReflectionTargetKind`, `DreamReflectionProposal`, `aggregate_recurring_reflections`, `extract_deterministic_failure_signals`, `persist_reflection_proposals`).
  - Enforce a cross-rollout recurrence gate (`min_distinct_rollouts >= 2`), secret redaction, and safe relative target-path validation before persisting proposals under `<memory_dir>/proposals/reflections/`.
  - Never mutate `SKILL.md`, `USER.md`, or built-in runtime prompts during dreaming.
- **Phase 2 (Morning Brief Surfacing & Explicit Apply/Revert — follow-up)**:
  - Surface at most 1–2 concise reflection proposals in Morning Brief (CLI / TUI / Alan GUI) with `View diff`, `Apply` (for `SkillPatch` and `UserPreference` only), `Dismiss`, and atomic `Revert`.
  - Add `alan memory reflect list | show | apply | dismiss` CLI escape hatch.
- **Phase 3 (Eval-Gated Filtering — follow-up)**:
  - Run `rollout::decision_point_eval` offline comparison (baseline vs proposed skill) on cited `Failure` frames and control `Action`/`Claim` frames so noisy or regressing proposals are dropped before reaching Morning Brief.

## Impact

- Affected specs: `runtime-memory-contract`, `runtime-memory-surfaces`
- Affected code: `crates/agent-engine/src/runtime/memory_dream.rs`, `crates/agent-engine/src/runtime/memory_dream/reflection.rs`, `crates/agent-engine/src/runtime/memory_dream/engine.rs`, `crates/agent-engine/prompts/memory_dream_analyze.md`, `crates/agent-engine/src/lib.rs`
- Security: Preserves ADR-0061 boundaries — rollout transcripts remain untrusted data, dreaming never auto-applies instruction changes, and all persisted proposal text is secret-scrubbed.
