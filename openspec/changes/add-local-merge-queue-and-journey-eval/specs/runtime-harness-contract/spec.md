## ADDED Requirements

### Requirement: Anchor deterministic E2E verification on Golden User Journeys

The repository SHALL maintain extensible Golden User Journeys (`J1`–`J6`) covering terminal PTY, OS sandbox confinement, compaction recovery, multi-stream isolation, Quartermaster (`q`) mounts, and MCP/GUI boundaries. `just e2e` SHALL run all journeys deterministically through real binaries with mock providers, consolidating or retiring redundant harness scripts.

#### Scenario: A change passes unit tests but breaks a Golden User Journey

- **WHEN** a candidate change breaks an observable end-to-end invariant in any of `J1`–`J6`
- **THEN** `just e2e` fails in the Merge Queue and blocks landing on `main` even if crate unit tests pass

### Requirement: Gate daily Stable promotion with an exact-SHA real-model Eval Scorecard

`just eval` SHALL run real-model `J1`–`J6` tasks against the signed `beta` binary of an exact `CANDIDATE_SHA` and emit a SHA-bound Eval Receipt against the prior `stable` baseline. Hard-redline violations SHALL fail promotion with zero tolerance; stochastic quality metrics SHALL allow bounded transient API retry and require both minimum pass-rate and non-regression thresholds.

#### Scenario: Real-model Eval detects a confinement breach or quality regression

- **WHEN** `just eval` records any hard-redline failure or drops below the pass-rate or baseline regression threshold on `CANDIDATE_SHA`
- **THEN** the daily Stable promotion is blocked and the failing case is recorded for conversion into a deterministic `just e2e` regression test
