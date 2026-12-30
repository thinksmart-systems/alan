# repository-quality-gate Specification

## Purpose

Define the single non-mutating and reproducible repository gate shared by local
development, Git hooks, and CI, including Rust quality, source-size and
dependency ratchets, Host-source safety, OpenSpec, and standalone distribution checks.

## Requirements

### Requirement: Repository quality has one canonical interface
Alan SHALL provide one non-mutating repository quality command used by local
development, repository Git hooks, and CI. The command MUST fail when any owned
clean-code, clean-architecture, or standalone-distribution check fails.

#### Scenario: Developer runs the quality gate
- **WHEN** a developer invokes the canonical repository quality command
- **THEN** it checks formatting without rewriting files
- **AND** it runs the curated Rust, source-hygiene, dependency, Host-source safety,
  OpenSpec, and standalone CLI/Host distribution checks

#### Scenario: Gate composition changes
- **WHEN** a required clean-code, clean-architecture, or distribution check is
  added or removed
- **THEN** the canonical command changes once
- **AND** local hooks and CI consume the updated interface without duplicating
  its internal command list

#### Scenario: Ambient Cargo output configuration differs
- **WHEN** a developer or CI environment configures another Cargo target
  directory or build target
- **THEN** the quality gate builds into its owned Host-target directory
- **AND** standalone-distribution checks inspect the executable produced by that run

#### Scenario: Dependency manifest and lockfile diverge
- **WHEN** a dependency manifest requires a Cargo.lock update that is not part
  of the change
- **THEN** dependency-resolving quality commands run in locked mode and fail
- **AND** the quality gate leaves Cargo.lock byte-for-byte unchanged

#### Scenario: Gate output is cached or retired
- **WHEN** local maintenance or CI caching handles quality-gate artifacts
- **THEN** it resolves the actual owned host-target output directory
- **AND** it preserves the build-artifact-lifecycle ownership and concurrency rules
- **AND** cached artifacts never substitute for running the required current-source checks

### Requirement: Rust lint semantics are reproducible
Alan SHALL pin one explicit Rust toolchain including rustfmt and Clippy. Local
quality checks and CI MUST use that pinned version.

#### Scenario: Local and CI lint the same commit
- **WHEN** the same commit is checked locally and in CI
- **THEN** rustc, rustfmt, and Clippy use the same pinned release
- **AND** floating `stable` does not select different lint semantics

#### Scenario: Toolchain is upgraded
- **WHEN** Alan adopts a newer Rust release
- **THEN** the pin and CI installation change together
- **AND** the complete quality gate passes before the upgrade merges

### Requirement: Clippy policy is curated and zero-baseline
Alan SHALL deny default compiler and Clippy warnings for all workspace targets
and features. Optional lints MUST be promoted individually only when their
current baseline is zero and they provide demonstrated correctness,
maintainability, or safety signal.

The initial curated policy SHALL require documented unsafe blocks, reject
redundant clones, reject `dbg!`, `todo!`, and `unimplemented!` in production
targets, and require reasons for explicit source lint suppressions. It MUST NOT
blanket-deny the full `pedantic`, `nursery`, `restriction`, or `cargo` groups.

#### Scenario: New curated finding is introduced
- **WHEN** a commit introduces a curated Clippy finding or an unexplained lint
  suppression
- **THEN** the canonical quality gate fails

#### Scenario: Suppression exists only in platform-gated Rust
- **WHEN** an `allow` or `expect` attribute without a reason is compiled only on
  a supported macOS target
- **THEN** a required macOS Rust-quality CI lane runs the same curated lint
  policy against that target
- **AND** the pull request cannot merge

#### Scenario: Test double uses an intentionally incomplete operation
- **WHEN** test-only code requires an explicit incomplete-operation stub
- **THEN** the production-target restriction does not misclassify it as shipped
  behavior
- **AND** the all-target default warning gate still applies

#### Scenario: Optional lint is proposed
- **WHEN** a maintainer proposes enabling another optional lint
- **THEN** the change records its signal and reaches a zero current baseline
  before making the lint fatal

### Requirement: Rust source debt ratchets downward
New Rust source files under `crates/` and `apps/alan-gui/` SHALL contain no more than 1,000 lines.
Existing files above that ceiling MUST have exact checked-in maximums, MUST NOT
grow, and MUST lower or remove their maximum whenever they shrink.

Line count is an AI-navigability and review ceiling. It MUST NOT be treated as
proof of module depth or as permission for cosmetic file splitting.

#### Scenario: New Rust file exceeds the ceiling
- **WHEN** a new Rust source file contains more than 1,000 lines
- **THEN** the quality gate fails

#### Scenario: Oversized existing file grows
- **WHEN** a baseline-listed Rust source file exceeds its recorded maximum
- **THEN** the quality gate fails

#### Scenario: Oversized existing file shrinks
- **WHEN** a baseline-listed Rust source file becomes shorter
- **THEN** the same change lowers its recorded maximum or removes the entry when
  the file reaches 1,000 lines or fewer
- **AND** later growth back to the old size fails

#### Scenario: Source and debt ledger grow together
- **WHEN** an existing oversized Rust file and its recorded maximum are both
  increased in one change
- **THEN** comparison with the pre-change ledger reports the debt growth
- **AND** the quality gate fails

#### Scenario: New source-size debt is added
- **WHEN** a file that was not in the pre-change ledger grows beyond 1,000 lines
  and is added to the current ledger
- **THEN** the new debt entry is rejected
- **AND** the quality gate fails

#### Scenario: Change an existing oversized GUI source
- **WHEN** a contributor modifies a GUI Rust source starting at 1,500 or more lines
- **THEN** its line count must decrease and the recorded maximum must follow
- **AND** adopting the GUI inventory cannot authorize new debt or raise an existing limit

#### Scenario: Standalone GUI change
- **WHEN** a pull request changes only GUI sources
- **THEN** required CI checks source sizes against the base revision even when CLI build jobs are skipped

### Requirement: Accepted dependency laws have one complete test surface
Alan SHALL enforce accepted normal-dependency laws for Alan crates through one
repository architecture module over Cargo's graph. The module SHALL cover
alan9 Kernel, File-Server Service crates, clients, adapters, composition owners,
the root `alan` composition crate, and explicitly recorded transitional edges.
The root composition crate MUST be recognized as an Alan dependency and MUST
NOT be accepted as a downstream crate dependency.

Duplicated per-crate manifest parsers MUST NOT be the durable architecture test
surface. The exact dependency ledger MUST be compared with the pre-change Git
reference. Recorded transitional edges MAY shrink, but an implementation PR
MUST NOT expand them by editing its Cargo graph and ledger together. A genuine
ownership-model expansion requires a dedicated OpenSpec or ADR and gate-policy
change.

#### Scenario: Forbidden dependency edge is added
- **WHEN** an Alan crate adds a normal dependency outside its accepted set
- **THEN** the architecture gate reports the package, expected edges, and actual
  edges
- **AND** the quality gate fails

#### Scenario: Transitional dependency is removed
- **WHEN** a refactor removes an accepted transitional dependency edge
- **THEN** the architecture inventory is tightened in the same change
- **AND** later reintroduction fails

#### Scenario: Development-only dependency supports a contract test
- **WHEN** a crate uses another Alan crate only as a dev-dependency for a public
  contract test
- **THEN** the normal-dependency law does not misclassify that test adapter as a
  production ownership edge

#### Scenario: Workspace crate is added
- **WHEN** a package is added to the Cargo workspace without a recorded
  dependency expectation
- **THEN** the architecture gate reports that the workspace inventory is not
  fully covered
- **AND** the quality gate fails

#### Scenario: Optional production dependency violates ownership
- **WHEN** a forbidden normal dependency is activated only by a non-default
  feature or target-specific declaration
- **THEN** the architecture gate includes that edge in its comparison
- **AND** the quality gate fails

#### Scenario: Dependency graph and ledger expand together
- **WHEN** a change adds a normal Alan dependency and records the same edge in
  the current dependency ledger
- **THEN** comparison with the pre-change ledger reports the expanded allowance
- **AND** the quality gate fails

#### Scenario: Downstream crate depends on the composition root
- **WHEN** a workspace package adds a normal dependency on the root `alan` crate
- **THEN** the architecture gate includes `alan` in the package's actual edges
- **AND** the forbidden inbound composition-root dependency fails the gate

### Requirement: Git hook and CI enforce the same gate
Alan SHALL provide a versioned pre-commit hook and an explicit installer for
the checkout. The hook SHALL check staged whitespace and invoke the canonical
quality interface. Pull requests and protected branches SHALL run the same
interface as a required CI check.

#### Scenario: Developer installs repository hooks
- **WHEN** a developer runs the supported hook installer
- **THEN** the checkout uses the versioned repository hook path
- **AND** later hook changes arrive through normal source updates

#### Scenario: Local hook is bypassed
- **WHEN** a commit is created with `--no-verify` or without installed hooks
- **THEN** required CI still runs the canonical quality gate
- **AND** a failing commit cannot merge through the protected branch gate

#### Scenario: Host platform hides gated source
- **WHEN** the canonical Linux quality job cannot compile macOS-gated Rust
  source
- **THEN** a required macOS Rust-quality job compiles and lints that source
- **AND** both required quality contexts must pass before merge

#### Scenario: Commit fails quality validation
- **WHEN** staged code violates a quality rule
- **THEN** the pre-commit hook exits non-zero with the owning check's diagnostic

#### Scenario: Unstaged content differs from the commit
- **WHEN** the working tree contains unstaged changes or untracked files
- **THEN** the pre-commit hook validates an index-only snapshot
- **AND** unstaged content cannot make invalid staged code pass

### Requirement: Quality enforcement precedes debt burn-down
The enforcement change SHALL create a separate
`refactor-clean-code-architecture-debt` change, and its first implementation PR
SHALL immediately follow the gate PR before unrelated feature work resumes.

#### Scenario: Gate PR merges
- **WHEN** `enforce-clean-code-architecture-gates` is merged
- **THEN** the next implementation PR begins the recorded source and
  architecture debt burn-down
- **AND** the burn-down proceeds through focused behavior-preserving slices

### Requirement: Debt refactor slices tighten executable budgets
Every refactor PR in this change SHALL reduce at least one recorded Rust source,
dependency, or Apple architecture debt budget and MUST update the owning
baseline in the same PR. It MUST NOT increase another debt budget to compensate.

#### Scenario: Oversized source is split by responsibility
- **WHEN** a refactor moves a cohesive responsibility out of a baseline-listed
  Rust file
- **THEN** the original file's maximum is lowered or removed in the same PR
- **AND** every resulting Rust source remains at or below its applicable maximum

#### Scenario: Transitional dependency is removed
- **WHEN** a responsibility moves to its durable crate owner
- **THEN** the old crate dependency is removed
- **AND** the accepted dependency graph is tightened in the same PR

#### Scenario: A refactor shifts debt elsewhere
- **WHEN** a slice reduces one budget but grows another oversized source,
  transitional dependency set, or another recorded source/dependency budget
- **THEN** the canonical quality gate fails

### Requirement: Rust oversized-source debt reaches zero
This change SHALL reduce every Rust source under `crates/` to no more than 1,000
lines and SHALL leave no `crates/` entries in the oversized-source baseline. Extracted modules
MUST represent coherent owners, adapters, models, or test suites rather than
fixed line ranges.

#### Scenario: Final Rust debt validation runs
- **WHEN** all Rust refactor slices are complete
- **THEN** no Rust source under `crates/` exceeds 1,000 lines
- **AND** the checked-in oversized-source baseline has no entries under `crates/`

#### Scenario: A cosmetic split is proposed
- **WHEN** an extracted module has no named responsibility or narrower review
  boundary
- **THEN** the slice is not considered complete even if line counts decrease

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
