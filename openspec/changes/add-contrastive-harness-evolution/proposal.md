# Change: Add Contrastive Harness Evolution Across Dream and Executable Arena

## Why

Alan already ships two complementary primitives on `main`:

1. **Offline Memory Dreaming & Skill Reflection** (`memory_dream`, `memory_dream::reflection`, `memory_dream::reflection_judge`, `memory_dream::hygiene`) consolidates finished rollouts into `MEMORY.md` / `topics/<slug>.md`, detects recurring behavioral friction (`min_distinct_rollouts >= 2`), gates proposals via `decision_point_eval` and an opt-in blind A/B text judge, and surfaces explicit `View diff / Apply / Dismiss / Revert` controls in Morning Brief and `alan memory reflect`.
2. **Executable `alan-arena` & `alan-branchfs`** (`crates/agent-engine/src/runtime/executable_arena/`, `crates/branchfs/`) runs opt-in, fail-closed OS-sandboxed CoW workspace bakeoffs (`clonefile` / `FICLONE` / `git worktree`) with default-denied network, zero secrets, an independent `read_only` verifier, immediate losing-clone purge, and exit-time `.patch` + scorecard flush.

Comparing this foundation against recursive open-world harness evolution (Harness², arXiv:2610.14224) exposes four concrete gaps that limit how well Alan turns execution friction into durable, low-cost capability gains:

- **Single-axis prose reflection**: `memory_dream_analyze.md` reflects on a single generic axis and `DreamReflectionProposal` only patches Markdown (`SKILL.md` / `USER.md`), lacking orthogonal **INV** (procedure / tool use / verification) vs **DOM** (domain contract / practitioner knowledge) framing, explicit component cost hierarchy (`Skill > Deterministic Script > Always-on prose`), and bundled deterministic helper scripts (`skills/<name>/scripts/*`).
- **Missing static package validation on reflection apply**: Skill proposals are not gated by `validate_skill_package` for missing triggers, dangling script references, or always-on text budget bloat.
- **Unseparated workspace facts vs transferable procedures**: `memory_dream_organize.md` and `hygiene.rs` do not explicitly distinguish workspace-anchored transient facts (which should expire via TTL and never be treated as universal truths) from transferable domain procedures (`cue / lesson / evidence`).
- **Bakeoff-only `alan-arena` without `KEEP_BASE` or Dream feedback**: `ExecutableArenaCoordinator` only selects a single winner among contenders; it cannot explicitly emit `KEEP_BASE` when no candidate beats the baseline, lacks an explicit `INV` vs `DOM` contrastive probe mode, and does not emit a structured behavioral-contrast summary into standard rollout evidence for offline Dream to harvest.

## What Changes

This change keeps a strict **one-merge, one-split** boundary:

- **Merge Harnessing-Level evolution into existing `Memory Dream`** (zero new reflection engine, zero new FileServer, strictly read-only and proposal-only):
  - Extend `memory_dream_analyze.md` and `DreamAnalyzedReflection` / `DreamReflectionProposal` with optional orthogonal `reflection_dimension` (`inv` | `dom`) and structured transferable experience metadata (`cue`, `lesson`, `evidence`).
  - Enforce explicit component cost preference (`Skill` and bundled deterministic helper `scripts/*` before always-on `USER.md` / `Agent Definition` prose) and allow `SkillPatch` / `SkillDraft` proposals to carry validated helper scripts under `skills/<name>/scripts/*`.
  - Gate skill reflection proposals and explicit `Apply` operations with static validation (`validate_skill_package`: trigger presence, no dangling local script references, and always-on budget check) with fail-closed rejection.
  - Extend `memory_dream_organize.md` and `hygiene.rs` to separate workspace-anchored transient facts (short-TTL eligible, anchored to a specific workspace/revision) from durable transferable domain procedures.
- **Keep Task-Level contrastive probing (`Propose–Probe–Compose`) as an independent explicit `alan-arena` operation** (never executed inside background Dream):
  - Add an opt-in contrastive probe flow to `executable_arena` and `alan-arena` (`mode = "executable"`, default `k = 1` pairing `INV` and `DOM` CoW contenders against a recorded base branch, still bounded by `max_contenders <= 4`, fail-closed OS sandbox gate, `network_denied = true`, and zero secrets).
  - Extend `ArenaVerifierScorecard` and `ArenaBakeoffResult` to support an explicit `KEEP_BASE` outcome (immediately discarding all contender clones when no contender improves on baseline or all fail checks) alongside single-winner adoption or verifier-guided composition notes.
  - Emit a secret-scrubbed, host-path-free behavioral-contrast summary (`ArenaContrastRecord`) into standard Rollout evidence so offline `Memory Dream` naturally consumes high-signal execution contrasts without granting Dream execution privileges.

## Impact

- Affected specs: `runtime-memory-contract`, `skill-system-contract`
- Affected code:
  - `crates/agent-engine/prompts/memory_dream_analyze.md`, `crates/agent-engine/prompts/memory_dream_organize.md`
  - `crates/agent-engine/src/runtime/memory_dream/reflection.rs`, `crates/agent-engine/src/runtime/memory_dream/hygiene.rs`
  - `crates/alan/src/cli/skill_authoring.rs`, `crates/alan/src/cli/memory/reflect.rs`
  - `crates/agent-engine/src/runtime/executable_arena/` (`mod.rs`, `specs.rs`, `orchestrator.rs`)
  - `crates/service-manager/packages/alan-arena/skills/alan-arena/SKILL.md`
- Delivery alignment: Respects the [ADR-0068](../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map) delivery map. No deferred phases (federated namespaces, plumbing, automatic input routing, or Live Apps) are activated. Static validation and Dream reflection hygiene can ship as small slices supporting `qualify-personal-daily-development`; executable arena probe extensions remain opt-in and gated by `just quality` and `cow_branch_arena_e2e`.
- Security: Preserves ADR-0026, ADR-0050, ADR-0060, and ADR-0061 invariants — Dream remains strictly read-only and proposal-only with zero shell/network access; `alan-arena` executable probe remains fail-closed behind OS confinement, denies network and secrets, never replays external effects, and never leaks raw Host filesystem paths.
