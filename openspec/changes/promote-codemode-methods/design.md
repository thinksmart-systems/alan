# Design: Codemode Method Promotion, Offline Example Replay, and Quartermaster Reuse (Phase 3)

## Context

By Phase 3, `codemode` already has:
- Phase 1: zero-authority OS-confined QuickJS worker over read-only `aP` +
  Host-owned Dynamic Taint Ledger;
- Phase 2: `Compute -> Propose` governed side effects + budgeted System 1 and
  read-only MCP integration.

[ADR-0077](../../../docs/adr/0077-self-hosting-personal-computing.md) warns
against two failure modes: (1) keeping throwaway scripts opaque so users cannot
find, edit, test, or keep what worked; and (2) inventing a parallel universal
plugin registry or letting saved code bypass current grants. Phase 3 resolves
both by reusing existing Action evidence, offline fixture replay over the same
confined worker, and Quartermaster (`q`) as the single package owner.

## Goals / Non-Goals

**Goals:**
- Provide a short, inspectable return path from any `codemode` Action result to
  its script revision, observed logical inputs, and offline replayable
  `Example` suite.
- Support zero-LLM, zero-live-mount local diff evaluation of draft script
  revisions against frozen `Example` snapshots.
- Promote verified scripts cleanly into Quartermaster `Package` `commands`
  revisions (`q.lock`, Permission-Diff, follow/pin/fork) with zero second
  package store and zero implicit authority grants.
- Keep optional worker pooling strictly opt-in, latency-evidence-gated, and
  non-leaky (fresh QuickJS `AsyncRuntime` per invocation; immediate kill on
  taint, timeout, OOM, or error).

**Non-Goals (Phase 3):**
- No automatic self-promotion of throwaway scripts by an Agent without explicit
  human acceptance.
- No implicit widening of mounts, credentials, or trust posture when invoking a
  promoted script.
- No copying raw private secrets or unredacted sensitive files into shared
  `Example` fixtures or package tarballs.
- No universal scripting ABI replacing Rust commands or `nsh` `.nshpkg` Live
  Apps.

## Decisions

### 1. Evaluation Manifest in Durable Action Evidence

Each completed `codemode` Action records a compact, redacted manifest alongside
its retained output (never duplicating large raw file payloads):
- `script_sha256`: content hash of the executed script source;
- `observed_inputs`: bounded list of `{ path, stat_length, revision_or_digest? }`
  for canonical `aP` paths actually opened by the broker;
- `tainted`: boolean + compact provenance summary;
- `proposal_digests`: digests of any Phase 2 proposals emitted;
- `stats`: elapsed time, call count, bytes read, decisions used.

### 2. Offline `Example` Fixtures & Zero-LLM Diff Runner

- **Capturing an Example**: An explicit user or Agent command builds a fixture
  under the owner's chosen scope containing:
  - `inputs`: explicit key-value map of logical `aP` paths to sanitized
    read-only snapshot bytes (redacted via existing secret scrubbing; any
    missing/unreadable source is recorded explicitly as a gap, never fabricated),
  - `expectation`: explicitly supplied expected `value` / `proposals` /
    invariants plus `supplied_by` attribution (per ADR-0077, a recorded output
    alone cannot silently define correctness without explicit acceptance).
- **Local Comparison**: The Host broker substitutes an in-memory read-only
  `FixtureNamespace` for `NamespaceFs` and executes both the baseline revision
  and the draft revision inside the identical OS-confined QuickJS worker,
  producing a deterministic JSON diff (`--json` parity for Agents and CLI).

### 3. Quartermaster (`q`) Promotion Without a Second Package Authority

- Promoted scripts are packaged as ordinary Quartermaster composable `Package`
  entries (`commands` facet) storing:
  - immutable content-addressed script source + typed parameter schema,
  - declared minimum read-only namespace expectations (informational/Permission-Diff
    evidence only, never an automatic mount grant),
  - optional bundled regression `examples/`.
- Invoking a promoted method resolves the pinned revision via Quartermaster and
  executes it inside the exact same OS-confined `codemode` worker under the
  **caller's live Process namespace, grants, `TaintLedger`, and policy**. If an
  expected mount is absent, invocation fails closed with `NotFound` /
  `CODEMODE_PATH_DENIED`.

### 4. Conditional Fresh-VM Warm Worker Pool

- Disabled by default; implemented only if Phase 1–2 benchmarks show subprocess
  spawn latency is a material bottleneck.
- Even when enabled:
  - The worker still runs inside the identical zero-FS, zero-network OS
    confinement profile;
  - Every invocation creates and drops a **brand-new `AsyncRuntime`** (zero
    shared JS heap across calls);
  - Any invocation that touches an untrusted mount (`TaintLedger` non-empty),
    hits OOM/timeout/cancellation, or returns an unexpected protocol error
    immediately **kills and discards** that worker process rather than
    returning it to the pool (preventing speculative or C-heap cross-taint
    leakage across invocations).

## Risks / Trade-Offs

- **Fixture leakage of sensitive data**: Capturing real file snapshots into
  `Example` fixtures could accidentally preserve secrets if shared later.
  Mitigation: run Alan's existing secret redaction pass on capture, keep
  examples local to the explicitly chosen scope by default, and require
  explicit review before packaging into a shareable Quartermaster `Package`.
- **Stale expectations when `aP` schemas evolve**: Bundled examples pin the
  observed input format; schema updates surface deterministically as local diff
  failures rather than silent production regressions.
