# Design: Signed Remote Distribution, Taps, `q.lock`, and Permission-Diff Gates for Quartermaster (Phase 2)

## Context

[ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
establishes the threat model for Alan's remote package distribution: mutable
references (`main` / `@latest`), install-time arbitrary code execution,
single-server registry compromise, typosquatting, silent permission creep on
upgrade, floating external runners (`npx -y` / `uvx`), and indirect prompt
injection embedded in documentation manuals (`/man`). Phase 1A shipped the
unified `Package` v2 model and `/mnt/package` `aP` tree (including placeholder
`/mnt/package/lock` and `/mnt/package/taps/`), and Phase 1B shipped the
first-class `Quartermaster` Desktop Tile. Phase 2 delivers end-to-end signed
remote distribution and audit gates across CLI, `Package Service`, and GUI.

## Goals / Non-Goals

**Goals:**
- Support signed Git-backed Taps (`alan-official` plus user-approved community
  Taps) with TUF-style role separation (offline root → timestamp, snapshot,
  targets), rollback/freeze protection, and optional Sigstore/Attestation
  provenance verification.
- Isolate all remote downloads inside a network-only confined Fetcher that has
  zero Host filesystem read authority, zero credentials, and zero code
  execution (`zero postinstall`).
- Persist deterministic, content-addressed `q.lock` state at `/mnt/package/lock`
  for reproducible installs, cross-machine sync, and offline `q verify`.
- Enforce Capability Bills before install and fail-closed Upgrade
  Permission-Diff gates whenever a new revision expands capabilities.
- Defend against prompt-injected `/man` upgrades via text diffs, hidden
  control/bidi character rejection, and human-gated control-plane confirmation
  for Agent-staged remote packages.

**Non-Goals:**
- No arbitrary `curl | sh`, Ruby formula execution, or `postinstall` lifecycle
  hooks.
- No centralized mandatory account login to download public packages.
- No silent auto-upgrade that widens capabilities or activates new runtimes
  without explicit human confirmation.
- No bypass of OS confinement, Two-Layer Secret Guard, or per-Workstream
  `allowed_mounts` (even for officially signed packages).

## Decisions

### 1. Isolated Network-Only Fetcher Architecture
- Remote retrieval is split strictly into two privilege-separated stages:
  1. **Confined Fetcher (`crates/os-host`)**: Runs inside OS confinement with
     outbound HTTPS allowed ONLY to the configured Tap / artifact origin URL,
     zero read access to Host user files or `Host Store` credentials, bounded
     download size/file-count/time limits, and write access solely to an
     ephemeral staging directory.
  2. **Verifier & Materializer (`Package Service`)**: Runs offline over the
     immutable staged bytes, checking TUF metadata expiry, monotonic version
     numbers (anti-rollback), Ed25519 signatures, optional attestation digests,
     normalized `tree_sha256`, symlink/traversal rules, and `/man` text hygiene
     before committing atomically into Package Store.

### 2. TUF-Style Signed Git Taps & Namespace Anti-Typosquatting
- Each Tap repository contains signed metadata files (`root.json`,
  `timestamp.json`, `snapshot.json`, `targets.json`) following TUF role
  separation:
  - Offline `root` key(s) sign role key assignments and support rotation and
    revocation;
  - Short-lived `timestamp` and `snapshot` metadata prevent freeze and mix-and-match
    attacks;
  - `targets` metadata maps canonical package IDs and versions to exact
    `commit`, `artifact_url`, `tree_sha256`, declared capability summary, and
    optional Sigstore/Attestation bundle references.
- **Namespace qualification**:
  - `alan-official` is pinned in Alan's distribution with bundled initial root
    key metadata; unqualified IDs (for example `q install github-fileserver`)
    resolve exclusively against `alan-official`.
  - Any third-party Tap MUST be registered explicitly (`q tap add <alias> <url>`)
    after human Trust-On-First-Use (TOFU) approval of the root key fingerprint,
    and packages from it MUST be referenced as `<alias>/<pkg>`. Third-party
    Taps can never shadow preinstalled or `alan-official` IDs.

### 3. Content-Addressed `q.lock`
- `Package Service` persists `q.lock` inside its System Store subtree and
  exposes it read-only at `/mnt/package/lock`:
  - Records `{tap, package_id, version, source_url, commit, tree_sha256,
    signer_key_id, attestation_digest, locked_at}` per installed package.
  - `q sync --locked` / `q verify` recomputes normalized tree hashes against
    `q.lock` and fails closed on any mismatch or missing signature.

### 4. Capability Bill & Deterministic Upgrade Permission-Diff Engine
- Every package revision derives a normalized `CapabilityBill`:
  - `facets`: `{manuals, commands, services, llm_drivers}`
  - `network_domains`: sorted set of declared outbound domains
  - `required_secrets` / `required_adc`: sorted set of credential IDs
  - `requested_access`: `none | read_only | read_write`
  - `risk_flags`: `{unpinned_runner, ...}`
- Comparing `old_bill` vs `new_bill` on upgrade produces a deterministic
  `CapabilityDiff`:
  - **Safe / Non-expanding**: `new_bill` adds no new executable/service facet,
    no new `network_domains`, no new `required_secrets`, no `read_only` →
    `read_write` escalation, and no new `risk_flags`. Existing active binding
    may remain active (with `/man` diff visible in audit log).
  - **Expanding**: Any capability widening triggers fail-closed gating—the new
    revision stages or commits without active runtime authority (holding prior
    or downgraded state) and emits a structured `permission_diff_required`
    event and Yield / `Quartermaster` review item highlighting exact additions
    for explicit human re-approval.

### 5. Agent-Specific `/man` Prompt-Injection Hardening
- **Control-plane separation**: Agent Processes have read access to
  `/mnt/package/taps/*`, `/mnt/package/installed/*`, and may invoke `stage` to
  fetch, verify, and compute a Capability Bill / Diff for a user-requested
  package. Committing a staged remote package into Package Store or elevating a
  binding requires explicit human confirmation via Alan's Yield / `Quartermaster`
  approval flow—never silently triggered by text read from `/man`, web pages,
  or tool output.
- **Manual text hygiene**: Materialization scans all `/man` UTF-8 text files
  and fails closed on Trojan Source Unicode bidirectional override characters
  (`U+202A..U+202E`, `U+2066..U+2069`, `U+200E`, `U+200F`, `U+061C`) and
  disallowed non-printing control characters, while rendering unified text diffs
  for human inspection during manual upgrades.

### 6. Stage-Time Pinning for Legacy External Runners
- When importing `mcp.json` entries referencing `npx`, `uvx`, `bunx`, or `pip`,
  the isolated stage workflow attempts to resolve explicit pinned versions when
  declared and warns loudly whenever a floating spec cannot be pinned offline,
  keeping the non-dismissible `unpinned_runner` badge in both `/mnt/package`
  status and the `Quartermaster` UI.

## Risks / Trade-Offs

- **Offline root key ceremony for `alan-official`**: Maintaining an offline
  root key alongside automated CI targets/timestamp rotation adds maintainer
  operational discipline. Mitigation: provide a small reproducible signing tool
  and runbook with short-lived online keys and tested root-rotation fixtures.
- **Friction on legitimate upgrades**: Pausing activation whenever a package
  adds a new domain or secret adds one click during upgrades. This trade-off is
  deliberate—preventing silent privilege escalation is the primary lesson from
  browser extension and npm/skill supply-chain attacks.
