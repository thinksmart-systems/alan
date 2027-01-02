# Design: Codemode Method Promotion, Offline Example Replay, and Quartermaster Reuse (Phase 3)

## Context

By Phase 3, `codemode` builds on three established baselines:
- **Phase 1 + `#1819` (`2027-01-01-use-native-typescript-vm`)**: zero-authority,
  ephemeral OS-confined upstream native `nshs` TypeScript VM worker
  (interpreter-only, no JavaScript fallback) over read-only `aP` + Host-owned
  Dynamic Taint Ledger (`ToolExecutionObservations`).
- **`#1850` (`2027-01-02-evolve-alan-development`)**: `keep_command` +
  `check_command` already ship pure TypeScript project-file checked command
  proposals (`codemode { file, input, keep_command: true }`), binding the exact
  evaluated `.ts` source bytes and observed example without installing, saving,
  or granting authority.
- **Phase 2 (`add-codemode-proposals-and-intelligence`)**: `Compute -> Propose`
  governed side effects (`alan.propose`) with taint-flush-before-dispatch, plus
  budgeted System 1 (`alan.llm.decide`) and strictly read-only MCP
  (`alan.mcp.callReadOnly`).

[ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md) warns
against two failure modes: (1) keeping throwaway scripts opaque so users cannot
find, edit, test, or keep what worked; and (2) inventing a parallel universal
plugin registry or letting saved code bypass current grants. Phase 3 resolves
the remaining gaps without duplicating `#1850`: Slice 3A adds Action Evaluation
Manifests and `FixtureNamespace` offline replay/diff for **async `aP`
TypeScript `codemode` scripts**, and Slice 3B adds explicit Quartermaster (`q`)
`Package` (`commands` facet) promotion and `q.lock` pinning as the single
package owner.

## Goals / Non-Goals

**Goals:**
- **Slice 3A**: Provide a short, inspectable return path from any async `aP`
  TypeScript `codemode` Action result to its compact redacted Action Evaluation
  Manifest (`script_sha256`, observed canonical `aP` input paths, taint status,
  proposal digests, stats) and offline replayable `Example` fixtures.
- **Slice 3A**: Support zero-LLM, zero-live-mount, zero-network local diff
  evaluation of baseline and draft async `aP` TypeScript revisions against
  frozen `Example` snapshots via `FixtureNamespace` inside the identical
  ephemeral OS-confined native `nshs` TypeScript VM worker (CLI `--json`
  parity).
- **Slice 3B**: Promote verified `codemode` TypeScript scripts (closing the
  installation/persistence gap left by `#1850`'s checked proposals and covering
  verified async `aP` scripts) cleanly into Quartermaster `Package` `commands`
  revisions (`schema_version = 2`, `q.lock` pinning, `Capability Bill` /
  `Permission-Diff`) with zero second package store and zero install-time
  authority grants.

**Non-Goals (Phase 3):**
- No duplication of `#1850` (`keep_command` + `check_command`) pure TypeScript
  project-file checked command proposal generation; pure-file trial and example
  checking stay on their shipped path (`crates/tools/src/codemode/command.rs`
  and `crates/tools/src/check_command.rs`).
- No warm worker pool or QuickJS runtime reuse: QuickJS was retired in `#1819`
  (`2027-01-01-use-native-typescript-vm`), immutable compiled-code reuse for pure
  computations already belongs to `nshs` native evaluation, and async `aP`
  `codemode` invocations remain ephemeral per-call OS-confined native `nshs`
  worker subprocesses with fresh mutable VM state.
- No automatic self-promotion of throwaway scripts by an Agent without explicit
  human acceptance.
- No implicit widening of mounts, credentials, or trust posture when promoting,
  installing, or invoking a promoted script.
- No copying raw private secrets or unredacted sensitive files into shared
  `Example` fixtures or package tarballs.
- No universal scripting ABI replacing Rust commands or `nsh` `.nshpkg` Live
  Apps.

## Decisions

### 1. Reconciled Boundaries Against `#1819` and `#1850`

- **Retired QuickJS worker pooling**: The earlier optional warm worker pool
  (formerly Task 4.1) targeted QuickJS startup overhead and is removed. QuickJS
  was retired in `#1819`; pure compiled-code reuse belongs to `nshs` native
  evaluation (`2027-01-01-use-native-typescript-vm`), while async `aP`
  `codemode` retains ephemeral per-invocation OS-confined native `nshs`
  TypeScript VM worker subprocesses so clean and tainted executions never share
  an OS process address space.
- **Zero duplication with `#1850` pure-file proposals**: Pure TypeScript
  project-file evaluation and checked command proposals (`codemode { file,
  input, keep_command: true }` and `check_command`) are already shipped and
  normative in canonical `ap-codemode/spec.md` (`Reuse a checked pure
  evaluation`). Phase 3 does not add a parallel pure-file checker; it delivers
  only Slice 3A (async `aP` TypeScript manifests + `FixtureNamespace` offline
  replay) and Slice 3B (Quartermaster `Package` `commands` promotion + `q.lock`
  pinning).

### 2. Slice 3A: Compact Redacted Action Evaluation Manifest

Each completed `codemode` Action records a compact, redacted manifest alongside
its retained output (never duplicating large raw file payloads or exposing raw
Host backing paths):
- `script_sha256`: content hash of the executed TypeScript source;
- `observed_inputs`: bounded list of `{ path, stat_length, revision_or_digest? }`
  for canonical `aP` paths actually opened by the Host broker;
- `tainted`: boolean + compact provenance summary from
  `ToolExecutionObservations`;
- `proposal_digests`: digests of any Phase 2 proposals emitted;
- `stats`: elapsed time, `aP` call count, bytes read, decisions used.

All manifest text passes through Alan's existing redaction and projection
pipeline before persistence.

### 3. Slice 3A: `FixtureNamespace` Offline `Example` Capture & Zero-LLM Diff Runner

- **Capturing an Example**: An explicit user or Agent command builds a fixture
  from an authorized async `aP` TypeScript `codemode` run under the owner's
  chosen scope containing:
  - `inputs`: explicit key-value map of canonical logical `aP` paths to
    sanitized read-only snapshot bytes (redacted via existing secret scrubbing;
    any missing or unreadable source is recorded explicitly as a gap, never
    fabricated),
  - `expectation`: explicitly supplied expected `value` / `proposals` /
    invariants plus `supplied_by` attribution (per ADR-0077, a recorded output
    alone cannot silently define correctness without explicit human
    acceptance).
- **Local Comparison**: The Host broker substitutes an in-memory read-only
  `FixtureNamespace` for `NamespaceFs` and checks/executes both the baseline
  revision and the draft revision inside the identical ephemeral OS-confined
  native `nshs` TypeScript VM worker with zero live mounts, zero network, zero
  live MCP, and zero LLM inference, emitting a deterministic JSON structural
  diff (`--json` parity for CLI and Agents). TypeScript type errors fail before
  any fixture `aP` I/O.

### 4. Slice 3B: Explicit Quartermaster (`q`) `commands` Promotion & `q.lock` Pinning

- Promoted scripts are packaged through the single existing Package Service as
  ordinary Quartermaster composable `Package` entries (`schema_version = 2`,
  `commands` facet) storing:
  - immutable content-addressed TypeScript source (`script_sha256`) + typed
    parameter schema (promoting either a `#1850` checked pure command proposal
    that was previously neither installed nor saved, or a verified async `aP`
    TypeScript `codemode` script),
  - declared minimum read-only namespace / proposal capability expectations
    (informational `Capability Bill` / `Permission-Diff` evidence only, never
    an automatic mount or approval grant),
  - optional bundled regression `examples/`.
- Package Service pins the promoted revision's normalized `tree_sha256` in
  `q.lock` (`/mnt/package/lock`). Installing grants zero runtime mounts,
  credentials, network access, or approval relaxations; later edits to an
  originating project file cannot mutate the pinned installed revision; and
  capability-expanding upgrades hold activation behind Quartermaster's
  `Permission-Diff` gate until explicit human re-approval.
- Invoking a promoted method resolves the pinned immutable revision via
  Quartermaster and checks/executes it inside the exact same ephemeral
  OS-confined native `nshs` TypeScript VM worker under the **caller's live
  Process namespace, grants, `TaintLedger` (`ToolExecutionObservations`), and
  active policy**. If an expected mount is absent, invocation fails closed with
  `NotFound` / `CODEMODE_PATH_DENIED`.

## Risks / Trade-Offs

- **Fixture leakage of sensitive data**: Capturing real file snapshots into
  `Example` fixtures could accidentally preserve secrets if shared later.
  Mitigation: run Alan's existing secret redaction pass on capture, keep
  examples local to the explicitly chosen scope by default, and require
  explicit review before packaging into a shareable Quartermaster `Package`.
- **Stale expectations when `aP` schemas evolve**: Bundled examples pin the
  observed input format; schema updates surface deterministically as local diff
  failures rather than silent production regressions.
- **Drift between checked proposals and installed commands**: Editing an
  originating project file after running `#1850` `keep_command` or after
  promotion must never silently substitute code. Mitigation: embed and pin the
  exact verified TypeScript source bytes by `script_sha256` and `q.lock`
  `tree_sha256`.
