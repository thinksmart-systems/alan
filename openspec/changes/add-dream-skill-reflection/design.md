# Design: Dream Skill & Prompt Reflection Loop

## Architectural Boundaries

1. **Untrusted Data Isolation (ADR-0061)**:
   - Rollout transcripts and tool results are untrusted inputs. Dreaming MUST NEVER automatically edit `SKILL.md`, `USER.md`, `AGENTS.md`, or runtime system prompts.
   - All reflection outputs are written as inert JSON proposals under `<memory_dir>/proposals/reflections/<id>.json` after `redact_secret_tokens` scrubbing and path-traversal rejection.

2. **Cross-Rollout Recurrence Gate (Anti-Overfitting)**:
   - Single-session failures often stem from transient environment issues or one-off mistakes and must not pollute skills or prompts.
   - `aggregate_recurring_reflections` groups candidates by `(target_kind, target_path, pattern_key)`, deduplicates `evidence_rollout` IDs, and emits a `DreamReflectionProposal` only when distinct rollouts reach `min_distinct_rollouts` (default `2`).

3. **Layered Target Hierarchy**:
   - `SkillPatch`: Targeted addendum/fix for an existing `SKILL.md`.
   - `SkillDraft`: Candidate new skill when a repeated multi-step workflow lacks one.
   - `UserPreference`: Recurring collaboration/style correction targeting `USER.md`.
   - `SystemDiagnostic`: Read-only diagnostic report for cross-project systemic issues (never auto-applied).

4. **Bridge to `rollout::decision_point_eval`**:
   - `extract_deterministic_failure_signals` consumes `extract_decision_points(items)` to harvest `DecisionPointKind::Failure` frames deterministically (zero extra LLM cost), giving Phase 1 deterministic multi-rollout failure clustering and giving Phase 3 direct frame references for offline before/after regression checks.
