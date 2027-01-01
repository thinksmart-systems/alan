# Codemode Method Promotion, Offline Example Replay, and Quartermaster Reuse (Phase 3)

## Why

The [development trial](../archive/2027-01-02-evolve-alan-development/design.md) covers
explicit pure file evaluations and checked command proposals only. This
larger proposal retains separate gates for namespace replay, packages and
worker reuse.

In Phases 1–2, `codemode` scripts are throwaway expressions generated per turn
to read, reduce, triage, and propose effects over `aP`. Over repeated personal
work, many of those scripts capture recurring workflows (such as auditing open
workstreams across `/mnt/catalog` and `/mnt/metrics`, checking repository
invariants, or triaging domain notes).

[ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md) defines
Alan's North Star return path: *"selected result -> evaluation -> resolved
binding -> definition at revision"*, and explicitly distinguishes keeping an
execution receipt, remembering a preference, and saving an executable method.
Phase 3 closes that loop for `codemode`—without inventing a second plugin ABI
or widening any authority—by letting users and Agents inspect durable `codemode`
action evidence, capture frozen offline `Example` fixtures, test edits locally
with zero LLM inference, and explicitly promote proven scripts into versioned
personal methods or Quartermaster `Package` commands (`q`, ADR-0074).

## What Changes

- **Inspectable Evaluation Evidence (`Definition` & `Evaluation` link)**:
  - Retains a compact, redacted execution manifest in durable Action evidence
    for each `codemode` run: content-addressed script SHA-256, normalized source
    reference, observed canonical input paths and revisions (without copying
    private secrets into logs), resource stats, and outcome/proposal digest.
- **Offline `Example` Capture & Zero-LLM Diff Comparison**:
  - Lets a user or Agent freeze an authorized past `codemode` run (or selected
    inputs plus an explicitly supplied expectation) into an immutable offline
    `Example` fixture containing mock read-only `aP` input snapshots and
    expected structured output/proposals.
  - Runs candidate script revisions locally inside the same OS-confined nshs
    worker against frozen `Example` inputs with zero live mounts, zero network,
    and zero LLM inference, emitting deterministic structural diffs before any
    promotion decision.
- **Explicit Promotion to Quartermaster `Package` (`q`) Without Widening Authority**:
  - Promotes a verified script into a versioned Quartermaster composable
    `Package` (`commands` facet with content-addressed revision and `q.lock`
    pinning per ADR-0074), with zero second package store.
  - Preserves strict separation between editing, accepting a revision,
    installing, binding, and authorizing effects: promoting or installing a
    method grants **zero** extra mounts, credentials, network access, or
    approval posture changes; every later invocation still runs under the
    caller's current Process namespace and active policy.
- **Measured Optional Warm Worker Pool**:
  - Only if Phase 1–2 telemetry demonstrates measurable latency from per-call
    subprocess startup (~5–15 ms), allows an opt-in confined worker pool that
    still creates a **fresh nshs VM per invocation**, enforces
    strict taint/memory/crash teardown (killing and discarding any worker that
    OOMs, times out, or reads untrusted mounts), and preserves identical
    security boundaries.

## Capabilities

### Modified Capabilities

- `ap-codemode`: Add content-addressed `codemode` evaluation manifests, offline
  `Example` fixture capture and zero-LLM local comparison inside the confined
  worker, explicit Quartermaster `Package` promotion without authority
  widening, and optional fresh-VM warm worker pooling gated on measured latency.
- `package-management-contract`: Allow Quartermaster `commands` packages to
  declare promoted `codemode` script definitions pinned by content revision
  while preserving zero install-time authority and existing Permission-Diff
  gates.

## Impact

- Implements **Phase 3** of Alan's three-phase Codemode progression; depends on
  Phase 2 (`add-codemode-proposals-and-intelligence`) and aligns with
  [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
  and [ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md).
- Affects `crates/tools/src/codemode/` (evaluation manifest, offline fixture
  broker, optional fresh-VM pool), `crates/service-manager/src/package/`
  (Quartermaster `commands` revision binding for promoted scripts), and
  `crates/alan` (CLI inspection/replay/promote subcommands with `--json`
  parity).
- Creates zero second package registry and preserves all `os-boundary-security`
  and `mcp2fs` invariants.
