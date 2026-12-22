# Tasks: Add Contrastive Harness Evolution Across Dream and Executable Arena

## Phase 1: Static Skill Hygiene & Dream Reflection Enhancement (Supports Daily-Use Qualification)

- [x] 1.1 Extend `validate_skill_package` in `crates/alan/src/cli/skill_authoring.rs` to detect dangling relative `scripts/<file>` references in `SKILL.md` and report always-on description/trigger hygiene diagnostics, with behavior-driven unit tests.
- [x] 1.2 Extend `DreamAnalyzedReflection` and `DreamReflectionProposal` in `crates/agent-engine/src/runtime/memory_dream/reflection.rs` with backward-compatible `dimension` (`inv` | `dom`), `experience` (`cue` / `lesson` / `evidence`), and optional `companion_scripts` under `skills/<name>/scripts/*` with path-traversal and secret-redaction checks.
- [x] 1.3 Update `crates/agent-engine/prompts/memory_dream_analyze.md` and `crates/agent-engine/prompts/memory_dream_organize.md` to enforce `INV` vs `DOM` framing, component cost hierarchy (`Skill > Script > Always-on`), and workspace-fact vs transferable-procedure separation.
- [x] 1.4 Wire fail-closed static skill validation into `apply_reflection_proposal` (including atomic pre-image snapshot + rollback for companion scripts) and add unit tests covering invalid script paths, dangling script references, and clean revert.
- [x] 1.5 Add TTL hygiene coverage in `crates/agent-engine/src/runtime/memory_dream/hygiene.rs` ensuring workspace-anchored transient notes expire cleanly while curated transferable topics and pending proposals remain untouched.

## Phase 2: Independent Task-Level Contrastive Probe in `executable_arena`

- [x] 2.1 Extend `ArenaVerifierScorecard` and `ArenaBakeoffResult` in `crates/agent-engine/src/runtime/executable_arena/orchestrator.rs` to support explicit `KEEP_BASE` verdicts (purging all contender CoW clones with zero pending winner flush) and optional `ArenaProbeProfile` (`inv` vs `dom`, `k = 1`) in `specs.rs`.
- [x] 2.2 Emit a secret-scrubbed, host-path-free `ArenaContrastRecord` into standard Rollout evidence upon `executable_arena` completion, and add deterministic extraction support in `memory_dream::reflection` so Dream can consume real CoW probe contrasts without executing code.
- [x] 2.3 Update `crates/service-manager/packages/alan-arena/skills/alan-arena/SKILL.md` to document the opt-in `INV` vs `DOM` contrastive probe pattern and `KEEP_BASE` outcome while preserving `read_only` as default.
- [x] 2.4 Add behavior-driven tests in `crates/agent-engine/src/runtime/executable_arena/tests.rs` and `crates/os-host/tests/cow_branch_arena_e2e.rs` covering `KEEP_BASE` clone cleanup, raw Host path rejection in contrast records, and Dream ingestion of contrast rollouts.

## Verification

- [x] 3.1 Run `just openspec-check` and `just quality`.
- [x] 3.2 Run targeted test suites (`cargo test -p alan-agent-engine memory_dream`, `cargo test -p alan-agent-engine executable_arena`, `cargo test -p alan skill_authoring`, and `cow_branch_arena_e2e`) and report `Operated runtime:` and residual risk.
