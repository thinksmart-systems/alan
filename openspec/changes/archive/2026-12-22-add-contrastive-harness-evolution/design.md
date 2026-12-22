# Design: Contrastive Harness Evolution Across Dream and Executable Arena

## Architectural Thesis: One Merge, One Split

Open-world recursive harness evolution separates into two timescales with incompatible safety and cost profiles:

1. **Harnessing-Level Evolution (Cross-Task, Offline, Read-Only)** belongs **inside existing `Memory Dream`** (`crates/agent-engine/src/runtime/memory_dream/`). Dream already owns rollout ingestion, cross-rollout recurrence gating (`min_distinct_rollouts >= 2`), secret scrubbing, `decision_point_eval` + blind A/B gating, inert proposal persistence, Morning Brief surfacing, and atomic `Apply`/`Revert`. Creating a second reflection engine would duplicate rollout scanning, proposal storage, and approval UX in violation of `AGENTS.md`.
2. **Task-Level Contrastive Probing (`Propose–Probe–Compose`, Synchronous, Executable)** belongs **outside Dream**, inside the existing explicit **`alan-arena` + `alan-branchfs`** CoW execution path (`crates/agent-engine/src/runtime/executable_arena/`). Dream must remain strictly zero-execution, low-budget, and safe for opportunistic background runs; live CoW probing requires OS-enforced sandboxing, explicit operator invocation, and bounded test-time compute budgets.

The two loops connect solely through **one-way durable file evidence** with zero runtime coupling:

```text
Explicit Task-Level Probe (alan-arena, mode="executable", k=1 INV vs DOM)
  └─ Runs confined CoW clones + deterministic checks + read-only Verifier (or KEEP_BASE)
  └─ Emits secret-scrubbed ArenaContrastRecord into standard Rollout evidence
        │
        ▼ (standard Rollout files; zero execution privilege granted to Dream)
Offline Memory Dream (Analyze → Organize → Eval-Gate → Morning Brief)
  └─ Harvests recurring INV/DOM friction & real contrast records across >=2 rollouts
  └─ Proposes Skill / bundled Script / Memory updates (fail-closed static validation)
  └─ User explicitly reviews & applies via Morning Brief / `alan memory reflect apply`
        │
        ▼ (Package Service / memfs)
Future Tasks & Future Arena Probes
  └─ Always boot from a clean baseline Agent Definition (no automatic harness carry-over)
  └─ Load approved Skills, helper Scripts, and domain Memory on demand
```

## Key Design Decisions

### 1. Orthogonal Reflection Dimensions & Component Cost Hierarchy (Dream)

- `DreamAnalyzedReflection` and `DreamReflectionProposal` gain optional, backward-compatible fields:
  - `dimension: Option<ReflectionDimension>` (`Inv` for procedure/tool-use/verification friction; `Dom` for domain contract/practitioner knowledge).
  - `experience: Option<TransferableExperience>` (`cue`, `lesson`, `evidence`) so durable lessons remain searchable and verifiable without inflating always-on prompt text.
  - `companion_scripts: Vec<ProposedSkillScript>` (strictly relative `skills/<name>/scripts/<file>` entries, secret-scrubbed and path-traversal-rejected) for deterministic extraction, conversion, or verification helpers.
- `memory_dream_analyze.md` instructs the read-only Analyze worker to match each diagnosed failure to the cheapest effective component:
  1. On-demand `SKILL.md` (`SkillPatch` / `SkillDraft`) — zero always-on token tax.
  2. Bundled deterministic `skills/<name>/scripts/*` helper — replaces error-prone token-by-token mechanical work.
  3. Always-on `USER.md` (`UserPreference`) — last resort, strictly bounded so static prompt cache prefixes remain compact.
- Existing `min_distinct_rollouts >= 2`, `redact_secret_tokens`, and `SystemDiagnostic` non-applicability invariants remain unchanged.

### 2. Fail-Closed Static Skill Validation on Proposal & Apply

Borrowing Harness²'s pre-rollout tree validation discipline without introducing a new schema:

- Extend `validate_skill_package` in `crates/alan/src/cli/skill_authoring.rs` (and expose shared validation helpers to `memory_dream::reflection`) to check:
  1. **Trigger discoverability**: `SKILL.md` has non-empty `name` matching the directory slug and actionable `description`.
  2. **No dangling local script references**: any relative `scripts/<file>` invocation referenced in `SKILL.md` must exist inside the package's `scripts/` directory (rejecting path escapes and missing helpers).
  3. **Bounded always-on footprint**: warn/fail in strict mode when always-on metadata or `USER.md` additions exceed configured character budgets.
- `apply_reflection_proposal` validates the staged `SKILL.md` + any companion `scripts/*` before committing atomically; invalid proposals fail closed and leave existing files untouched.
- **Confirmed approval UX**: surfacing the full companion script diff in Morning Brief and `alan memory reflect show` before explicit `Apply` (with atomic snapshot `Revert`) is sufficient; no separate risk-tier approval flow is introduced.

### 3. Workspace Facts vs Transferable Domain Procedures (Organize & Hygiene)

- `memory_dream_organize.md` distinguishes:
  - **Workspace-anchored facts** (e.g., transient file mappings, one-off branch names, local environment quirks): explicitly anchored (`in this workspace ...`), stored in short-lived working/topic caches eligible for deterministic TTL GC in `memory_dream/hygiene.rs`, and never promoted as universal cross-project rules.
  - **Transferable domain procedures**: durable commands, invariants, and `cue / lesson / evidence` records stored in `topics/<slug>.md` or proposed as `SkillPatch`/`SkillDraft`.
- Every new agent turn/workstream continues to start from a clean baseline `Agent Definition`; prior skills and domain procedures are retrieved on demand rather than automatically chained across tasks.

### 4. Task-Level Contrastive Probe & `KEEP_BASE` in `executable_arena`

- Extend `ExecutableArenaRequest` and `ArenaVerifierScorecard` in `crates/agent-engine/src/runtime/executable_arena/` without changing the default `ArenaMode::ReadOnly` posture:
  - Support an explicit contrastive probe configuration (`probe_profile: Option<ArenaProbeProfile>`) with a good-enough default: when invoked via `$alan-arena` in `mode = "executable"` without custom contender prompts, default to `k = 1` (`inv` procedure contender + `dom` domain contender against `base_branch_id`, capped at `max_contenders <= 4`) without adding a new CLI/TUI slash command surface.
  - Add an explicit `ArenaVerdictKind` (`SelectCandidate` | `KeepBase` | `ComposeGuidance`):
    - When `KeepBase` is returned (e.g., all contenders fail deterministic checks or none beats the baseline), `ExecutableArenaCoordinator` immediately purges all contender CoW clones, records `selected_candidate_id = None` / `kept_base = true`, and writes zero `.patch` artifacts for adoption.
  - Record a compact, secret-scrubbed, host-path-free `ArenaContrastRecord` (baseline summary, per-contender role/dimension, `diff_summary`, `checks_summary`, verifier verdict and rationale) into standard Rollout evidence so offline Dream can later extract high-confidence reflection candidates from real execution contrasts.
- All existing `executable_arena` invariants remain non-negotiable: fail-closed OS sandbox gate (`Seatbelt` / `LinuxReifiedNamespace` / `Landlock`), single narrowed `ReadWrite` CoW clone mount per contender, `network_denied = true`, zero Host Store secrets, `read_only = true` Verifier, and no replay of external side effects.

## Non-Goals

- No new aP FileServer (`harnessfs`), no background daemon, and no automatic self-modification of `SKILL.md`, `USER.md`, or built-in runtime prompts.
- No multi-iteration ($k > 1$) autonomous test-time budget escalation by default; `k = 1` explicit opt-in probe is the initial scope.
- No activation of deferred ADR-0068 phases (Phase 3 federated namespaces, Phase 4 plumbing, Phase 5 automatic input routing, or Phase 8 Live Apps).
