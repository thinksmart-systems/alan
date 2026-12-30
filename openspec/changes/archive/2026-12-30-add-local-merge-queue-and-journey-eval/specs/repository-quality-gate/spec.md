## ADDED Requirements

### Requirement: Serialize linear landings through a local single-writer merge queue

Internal agent development SHALL land on `main` linearly via a single-writer local Merge Queue without merge commits or force-pushes. The queue SHALL batch non-core changes up to three, run core changes (`alan-kernel`, `agent-engine`, `sandbox`, `provider-routing`) solo with interleaved ABBA benchmarks, and gate exact SHAs with zero-work guards, diff-scoped fault injection, and deterministic E2E checks.

#### Scenario: A batched merge queue run fails on one faulty change

- **WHEN** a batch of two or three candidate changes fails any Layer B merge gate
- **THEN** the queue fails closed without pushing `main`
- **AND** bisects the batch in `O(log N)` runs to bounce only the faulty change back to its author while landing clean changes linearly

#### Scenario: A gate silently executes zero tests

- **WHEN** a path filter or test invocation results in zero executed tests for an affected crate or journey
- **THEN** the zero-work guard fails the Merge Queue run rather than reporting a false pass

### Requirement: Enforce flagship heterogeneous blind review before queue admission

Every internal change SHALL pass a local read-only blind review before entering the Merge Queue. The reviewer SHALL be selected from an explicit flagship allowlist with a different model family than the builder, SHALL receive only the diff, task goal, design principles, and affected journey contracts without the builder's conversation history, and SHALL block only on reproducible bugs, hard-invariant violations, or broken user journeys for at most two rounds.

#### Scenario: Builder and reviewer share a model family or reviewer is non-flagship

- **WHEN** a review dispatch attempts to assign the same model family as the builder or a model outside the flagship reviewer allowlist
- **THEN** queue admission rejects the review configuration and requires an eligible heterogeneous flagship reviewer

### Requirement: Separate local development binary from installed stable binary

The repository SHALL provide an isolated local installation target (`alan-dev`) so maintainers can test newly landed `main` builds immediately without overwriting the installed signed `stable` `alan` binary.

#### Scenario: Maintainer installs a fresh main build locally

- **WHEN** a maintainer runs `just install-dev` or the Merge Queue refreshes the local dev binary
- **THEN** `~/.local/bin/alan-dev` is updated while `~/.local/bin/alan` remains untouched on its installed `stable` release

### Requirement: Debounce Beta packaging and gate daily Stable promotion on exact-SHA Eval

The Beta release workflow SHALL package and notarize `main` on a scheduled cadence (when new eligible commits exist) plus manual dispatch rather than cancelling overlapping builds on every push. Daily Stable promotion SHALL verify that the candidate `beta` SHA has green cross-platform CI and a passing real-model Eval Receipt before auto-incrementing the SemVer patch version and publishing an immutable `stable` release.

#### Scenario: No new commits landed since the last Stable release

- **WHEN** the daily promotion job runs and the latest eligible `beta` SHA matches the current `stable` release SHA
- **THEN** the job exits cleanly with zero LLM evaluation spend and publishes no new tag or release
