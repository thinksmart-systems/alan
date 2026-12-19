# Tasks: Add Dream Skill & Prompt Reflection Loop

## Phase 1: Read-Only Detection & Proposal Persistence
- [x] Author `add-dream-skill-reflection` OpenSpec (`proposal.md`, `design.md`, `tasks.md`, spec deltas) and pass `just openspec-check`.
- [x] Add `memory_dream::reflection` (`ReflectionTargetKind`, `DreamAnalyzedReflection`, `DreamReflectionProposal`, cross-rollout recurrence aggregation, secret redaction, path-confinement validation, deterministic `decision_point_eval` failure signal extraction, and atomic JSON persistence under `proposals/reflections/`).
- [x] Extend `DreamAnalysisPatch`, `DreamRunOutcome`, `memory_dream_analyze.md`, and `memory_dream/engine.rs` to persist qualifying reflection proposals read-only without mutating skills or prompts.
- [x] Add unit tests covering single-rollout suppression, multi-rollout aggregation, path-traversal rejection, secret redaction, and deterministic `Failure` frame signal extraction.

## Phase 2: Morning Brief Surfacing & Explicit Apply/Revert
- [x] Surface top 1–2 reflection proposals in `PendingMorningBrief` (CLI / TUI / Alan GUI) with `View diff`, `Apply`, `Dismiss`, and atomic `Revert`.
- [x] Add `alan memory reflect list | show | apply | dismiss` CLI subcommands with strict allowed-root path confinement.

## Phase 3: Eval-Gated Proposal Filtering
- [x] Run `rollout::decision_point_eval` offline comparison on cited `Failure` frames and healthy control frames before promoting proposals to Morning Brief.
