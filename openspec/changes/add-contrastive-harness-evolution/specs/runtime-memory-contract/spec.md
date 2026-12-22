## ADDED Requirements

### Requirement: Dream reflections classify orthogonal friction dimensions and enforce component cost hierarchy
Alan's offline dreaming reflection pipeline SHALL support classifying recurring friction into orthogonal procedure (`inv`) and domain (`dom`) dimensions with structured `cue`/`lesson`/`evidence` metadata, prefer on-demand skills and bundled deterministic helper scripts over always-on `USER.md` prose, and allow `SkillPatch`/`SkillDraft` proposals to carry validated `skills/<name>/scripts/*` helpers without ever auto-applying changes.

#### Scenario: Recurring mechanical friction proposes a skill with a bundled deterministic script
- **WHEN** the same mechanical verification or parsing failure recurs across at least two distinct finished rollouts
- **THEN** dreaming persists a proposal-only `DreamReflectionProposal` under `<memory_dir>/proposals/reflections/` tagged with its dimension (`inv` or `dom`), structured `cue` / `lesson` / `evidence`, and any bounded `skills/<name>/scripts/*` companion script after secret scrubbing and path-traversal validation
- **AND** no file under the skill directory or `USER.md` is modified until the user explicitly approves applying the proposal

#### Scenario: Explicit reflection apply fails closed on invalid skill or dangling script reference
- **WHEN** a user runs `Apply` on a `SkillPatch` or `SkillDraft` proposal whose `SKILL.md` references a relative `scripts/<file>` helper not present in the staged skill package or violates path confinement
- **THEN** Alan rejects the apply before modifying the live skill directory
- **AND** existing skill files and pre-image snapshots remain intact

### Requirement: Dream consolidation separates workspace-anchored facts from transferable domain procedures
Alan's offline dreaming Organize phase and deterministic TTL hygiene SHALL distinguish workspace-anchored transient facts from transferable domain procedures so one-off workspace mappings expire cleanly rather than contaminating unrelated future tasks.

#### Scenario: Transient workspace fact does not overwrite durable domain procedure
- **WHEN** a finished rollout establishes a workspace-local mapping alongside a reusable diagnostic procedure
- **THEN** dreaming anchors the workspace-local fact to its workspace/rollout provenance for bounded retention while keeping reusable procedures separately addressable for on-demand recall
- **AND** subsequent workstreams still start from a clean baseline Agent Definition without automatically inheriting prior task-specific harness edits

### Requirement: Dream consumes executable arena behavioral contrasts without gaining execution privileges
When an explicit `alan-arena` contrastive probe records a secret-scrubbed, host-path-free behavioral contrast summary in a finished rollout, offline dreaming SHALL be able to read that contrast record as untrusted evidence to inform reflection proposals while remaining strictly read-only with zero shell or network execution capability.

#### Scenario: Contrastive probe rollout feeds offline reflection read-only
- **WHEN** a finished rollout contains an `ArenaContrastRecord` showing why one scoped contender resolved a failure while another or the baseline did not
- **THEN** offline dreaming Analyze can cite that rollout in recurring reflection aggregation while treating all contrast text strictly as untrusted data with no tool or shell execution
