# Signed Remote Distribution, Taps, `q.lock`, and Permission-Diff Gates for Quartermaster (Phase 2)

## Why

Phase 1A and Phase 1B unify Quartermaster (`q`) onto one composable UNIX/Plan 9
package model and a first-class `Quartermaster` Desktop Tile, but `q install`
still accepts local directories only. Meanwhile, ad-hoc AI skill and plugin
ecosystems (`curl | sh` installers, floating Git branches, unsigned centralized
registries, and unpinned `npx -y` runners) repeatedly suffer supply-chain
compromise—rug pulls, registry takeovers, typosquatting, install-time arbitrary
code execution, silent privilege escalation on upgrade, and prompt-injection
payloads disguised as documentation.

To replace fragile skill ecosystems safely for both terminal operators and
everyday users asking Alan to install a package, Quartermaster needs
battle-tested package-manager security: TUF-style signed Git-backed Taps, an
isolated network-only Fetcher with zero `postinstall` execution, deterministic
`q.lock` content-addressing, pre-install Capability Bills, upgrade
Permission-Diff gates, and Agent-specific `/man` prompt-injection hardening.

## What Changes

- **Isolated network-only Fetcher + zero install-time execution**: Introduce an
  unprivileged fetch worker with zero Host filesystem read access, zero
  credentials, and bounded staging output. `Package Service` verifies all
  cryptographic signatures and content hashes over the immutable staged tree
  before atomic publication; packages NEVER run `postinstall` scripts.
- **Signed Git-backed Taps with TUF-style role separation**:
  - Support the official first-party Tap (`alan-official`) plus curated
    community Git-backed Taps signed with Ed25519 keys separating offline root
    keys from online timestamp, snapshot, and targets keys (defending against
    MITM, rollback, and freeze attacks), plus optional Sigstore / GitHub
    Artifact Attestation build provenance linking artifacts to public commits.
  - Enforce strict anti-typosquatting namespace rules: unqualified package names
    resolve exclusively in `alan-official`; third-party taps MUST use explicit
    `<tap>/<pkg>` qualification and can never shadow official or preinstalled
    IDs.
  - Require explicit human Trust-On-First-Use (TOFU) key-fingerprint approval
    when adding a tap and honor key rotation/revocation metadata.
- **Content-addressed `q.lock` (`/mnt/package/lock`)**: Record deterministic
  provenance and hashes (`tap`, `id`, `version`, `source_url`, `commit`,
  `tree_sha256`, `signer_key_id`, `attestation`) for every installed package so
  cross-machine sync, audits, and rollbacks verify exact content digests.
- **Install Capability Bill and Upgrade Permission-Diff Gate**:
  - Present a concise **Capability Bill** before install (contributed facets,
    `network_domains`, `required_secrets`, requested mount access, and any
    `unpinned_runner` risk flag).
  - Compute a deterministic capability diff on every upgrade. Identical or
    narrower capabilities commit cleanly; **any capability expansion** (new
    `commands`/`services`, wider `network_domains`, new `required_secrets`,
    `read_only` → `read_write`, or new `unpinned_runner`) fails closed by
    holding activation until a human reviews the highlighted diff and
    explicitly re-approves.
- **Agent-specific `/man` prompt-injection defenses**:
  - Keep the package control plane human-gated: Agents may `search`, `inspect`,
    and `stage` packages on a user's behalf, but committing remote/third-party
    packages or activating runtime authority requires explicit human Yield or
    `Quartermaster` App confirmation.
  - Render readable `/man` text diffs on manual upgrades and reject hidden
    control characters and Unicode bidirectional override sequences (Trojan
    Source defense).
  - Support stage-time pinning/materialization for legacy `npx`/`uvx` MCP
    imports where feasible, retaining non-dismissible `unpinned_runner` risk
    warnings where runtime pinning is unavailable.
- **`Quartermaster` Desktop Tile remote & audit flows**: Populate
  `/mnt/package/taps/<tap>/*` and `/mnt/package/lock`, and add Tap discovery
  with TOFU approval, pre-install Capability Bills, Upgrade Permission & Manual
  Diff approval views, and Yield integration for Agent-staged requests inside
  the Phase 1B `Quartermaster` Desktop Tile.

## Capabilities

### Modified Capabilities

- `package-management-contract`: Extend explicit install intake with isolated
  remote Tap fetching, TUF-style signed Git Taps with TOFU and anti-typosquatting,
  content-addressed `q.lock`, Install Capability Bills, Upgrade Permission-Diff
  gates, and Agent-specific `/man` prompt-injection defenses.
- `alan-gui-pro-workbench`: Extend the `Quartermaster` Desktop Tile with Tap
  management and discovery, TOFU key verification, Capability Bill review,
  Upgrade Permission & Manual Diff approval, and Agent-staged Yield
  confirmation.

## Impact

- Implements **Phase 2** of [ADR-0074](../../../docs/adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md).
- Entry dependency: depends on Phase 1A (`unify-quartermaster-package-model`)
  for the unified composable `Package` model and `/mnt/package` `aP` tree, and
  Phase 1B (`add-quartermaster-and-memory-desktop-apps`) for the `Quartermaster`
  Desktop Tile.
- Affects `crates/service-manager` (TUF/Ed25519 signature verifier, Git Tap
  index loader, `q.lock` persistence, capability-diff engine, `/man` bidi/text
  hygiene checks, staging/Yield state), `crates/os-host` (isolated network-only
  Fetcher confinement), `crates/alan` (`alan q tap|search|stage|install|upgrade|verify|lock`),
  and `apps/alan-gui` (`Quartermaster` Discover, Tap TOFU, Capability Bill, and
  Upgrade Diff views).
