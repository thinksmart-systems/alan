# Codemode Method Promotion, Offline Example Replay, and Quartermaster Reuse (Phase 3)

## Why

Two prerequisites have already landed on `main`:

- The [native TypeScript VM transition](../archive/2027-01-01-use-native-typescript-vm/design.md)
  (`#1819`) checks and runs both pure TypeScript functions and async `aP`
  `codemode` scripts directly on the upstream native `nshs` TypeScript VM
  (interpreter-only, zero JavaScript fallback).
- The [development trial](../archive/2027-01-02-evolve-alan-development/design.md)
  (`#1850`, `keep_command` + `check_command`) already ships checked command
  proposals for **pure TypeScript project-file evaluations**, capturing the
  exact evaluated source bytes and observed value example without installing,
  saving, or granting authority.

In Phases 1–2, async `aP` TypeScript `codemode` scripts are throwaway
expressions generated per turn to read, reduce, triage, and propose effects
over `aP`. Over repeated personal work, many of those scripts capture recurring
workflows (such as auditing open workstreams across `/mnt/catalog` and
`/mnt/metrics`, checking repository invariants, or triaging domain notes).

[ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md) defines
Alan's North Star return path: *"selected result -> evaluation -> resolved
binding -> definition at revision"*, and explicitly distinguishes keeping an
execution receipt, remembering a preference, and saving an executable method.
Without duplicating `#1850`'s pure-file checked command proposals, Phase 3
closes the two genuinely remaining gaps: **(Slice 3A)** inspectable Action
Evaluation Manifests and offline `FixtureNamespace` `Example` replay/diff for
**async `aP` TypeScript `codemode` scripts**, and **(Slice 3B)** explicit
**Quartermaster (`q`) `Package` (`commands` facet)** promotion and `q.lock`
pinning (`q`, ADR-0074) with zero second package store and zero authority
widening.

## What Changes

- **Slice 3A — Action Evaluation Manifest & Offline `FixtureNamespace` Replay (Async `aP` TypeScript)**:
  - Retains a compact, redacted Action Evaluation Manifest in durable Action
    evidence for each `codemode` run: content-addressed `script_sha256`,
    observed canonical `aP` input paths and bounded metadata/revisions (without
    copying raw file payloads or private secrets into logs), taint status,
    proposal digests, and resource stats.
  - Lets a user or Agent capture an authorized past async `aP` TypeScript
    `codemode` run (or selected inputs plus an explicitly attributed
    expectation) into an immutable offline `Example` fixture containing
    sanitized read-only `aP` input snapshots and expected structured
    output/proposals, recording missing or unreadable sources explicitly as
    gaps.
  - Runs baseline and draft async `aP` TypeScript revisions locally inside the
    same ephemeral OS-confined native `nshs` TypeScript VM worker against an
    in-memory read-only `FixtureNamespace` with zero live mounts, zero network,
    and zero LLM inference, emitting deterministic structural diffs with CLI
    `--json` parity before any promotion decision.
- **Slice 3B — Explicit Promotion to Quartermaster `Package` (`commands` Facet) Without Widening Authority**:
  - Closes the installation and persistence gap where `#1850` produces checked
    command proposals without installing or saving—and extends promotion to
    verified async `aP` TypeScript `codemode` scripts—by packaging verified
    scripts into versioned Quartermaster composable `Package` entries
    (`schema_version = 2`, `commands` facet with content-addressed revision and
    `q.lock` pinning per ADR-0074), with zero second package store.
  - Preserves strict separation between editing, accepting a revision,
    installing, binding, and authorizing effects: promoting, pinning, or
    installing a method grants **zero** extra Host Mounts, service mounts,
    credentials, network access, or approval posture relaxations; upgrades pass
    Quartermaster's `Capability Bill` / `Permission-Diff` gate; and every later
    invocation still runs inside the ephemeral OS-confined native `nshs`
    TypeScript VM worker under the caller's live Process namespace,
    `TaintLedger`, and active policy.

## Capabilities

### Modified Capabilities

- `ap-codemode`: Add compact redacted Action Evaluation Manifests,
  `FixtureNamespace` offline `Example` capture and zero-LLM diff comparison
  inside the ephemeral OS-confined native `nshs` TypeScript VM worker for async
  `aP` TypeScript `codemode` scripts (CLI `--json` parity), complementing
  shipped `#1850` pure-file `keep_command` proposals without duplicating them;
  and enforce caller-live-authority execution with zero authority widening for
  promoted `codemode` methods.
- `package-management-contract`: Allow Quartermaster `commands` packages
  (`schema_version = 2`) to declare promoted `codemode` TypeScript script
  definitions pinned by content revision in `q.lock` (with optional bundled
  regression `examples/`) while preserving zero install-time authority and
  existing `Capability Bill` / `Permission-Diff` gates.

## Impact

- Implements **Phase 3** of Alan's three-phase Codemode progression; gated on
  Phase 2 (`add-codemode-proposals-and-intelligence`) merge and canonical spec
  sync, building on `#1819` (native `nshs` TypeScript VM) and `#1850`
  (`keep_command` + `check_command`), and aligned with
  [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
  and [ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md).
- Affects `crates/tools/src/codemode/` (redacted Action Evaluation Manifest,
  `FixtureNamespace` offline replay/diff broker over the native `nshs`
  TypeScript VM worker), `crates/service-manager/src/package/` (Quartermaster
  `commands` facet revision binding, `q.lock` pinning, and Permission-Diff
  capability bills for promoted scripts), and `crates/alan` (CLI
  inspection/capture/diff/promote subcommands with `--json` parity).
- Creates zero second package registry and preserves all `os-boundary-security`
  and `mcp2fs` invariants.
