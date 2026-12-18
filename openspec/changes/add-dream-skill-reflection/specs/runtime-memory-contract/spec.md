## ADDED Requirements

### Requirement: Offline dreaming detects recurring behavioral friction as proposal-only reflections
Alan's offline dreaming Analyze phase SHALL optionally detect recurring workflow friction across finished rollouts (targeting skills, user preferences, or read-only system diagnostics) and persist qualifying items solely as inert proposals under `<memory_dir>/proposals/reflections/` without mutating any skill, `USER.md`, or runtime prompt file.

#### Scenario: Single-rollout failure does not emit a reflection proposal
- **WHEN** a workflow failure or user correction appears in only one rollout (even if repeated multiple times within that same rollout)
- **THEN** cross-rollout reflection aggregation suppresses the candidate and writes no proposal file

#### Scenario: Multi-rollout recurring friction persists a secret-scrubbed reflection proposal
- **WHEN** the same friction pattern recurs across at least two distinct finished rollouts
- **THEN** dreaming aggregates the distinct `evidence_rollouts`, scrubs secrets via `redact_secret_tokens`, rejects unsafe path traversal targets, and atomically writes a `DreamReflectionProposal` JSON file under `proposals/reflections/`
- **AND** no `SKILL.md`, `USER.md`, or built-in runtime prompt file is modified automatically
