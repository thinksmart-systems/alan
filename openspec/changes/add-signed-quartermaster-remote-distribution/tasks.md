## 1. Isolated Network-Only Fetcher (`crates/os-host`, `crates/service-manager`)
- [x] 1.1 Implement a confined network-only Fetcher worker with zero Host filesystem read access, zero credentials, origin-bound HTTPS egress, and bounded staging output limits.
- [x] 1.2 Wire staged remote snapshots through offline `Package Service` validation with zero install-time script execution (`zero postinstall`).

## 2. Signed Git-Backed Taps, TUF Verification & `q.lock` (`crates/service-manager`, `crates/alan`)
- [x] 2.1 Implement Ed25519 TUF-style metadata verification (`root`, `timestamp`, `snapshot`, `targets`) with anti-rollback version checks, expiry enforcement, key rotation/revocation, and optional Sigstore/Attestation digest checks.
- [x] 2.2 Implement Tap management (`alan q tap add|list|sync|remove`), mandatory human TOFU fingerprint confirmation for third-party Taps, and strict anti-typosquatting qualification (`alan-official` short names vs mandatory `<tap>/<pkg>`).
- [x] 2.3 Implement content-addressed `q.lock` persistence, `/mnt/package/lock` and `/mnt/package/taps/<tap>/*` `aP` projections, and `alan q verify` / `alan q sync --locked`.

## 3. Capability Bill, Upgrade Permission-Diff Gate & `/man` Hygiene (`crates/service-manager`, `crates/agent-engine`)
- [x] 3.1 Implement deterministic `CapabilityBill` extraction and `CapabilityDiff` comparison on upgrades so any expanded facet, `network_domains`, `required_secrets`, `access`, or `unpinned_runner` flag fails closed until explicit human re-approval.
- [x] 3.2 Implement `/man` text hygiene checks rejecting Unicode bidirectional override sequences and disallowed control characters, plus unified text diffs for manual upgrades.
- [x] 3.3 Enforce human-gated control-plane confirmation (Yield / `Quartermaster` approval) so Agents may `search`, `inspect`, and `stage` packages but cannot silently commit untrusted remote packages or elevate runtime grants.
- [x] 3.4 Add stage-time pinning support and non-dismissible `unpinned_runner` risk flagging for legacy `npx`/`uvx`/`bunx`/`pip` MCP imports.

## 4. `Quartermaster` Desktop Tile Remote & Audit UX (`apps/alan-gui`)
- [x] 4.1 Add Tap management with TOFU key-fingerprint confirmation and Discover/Search browsing over `/mnt/package/taps/<tap>/index.json`.
- [x] 4.2 Add pre-install Capability Bill review, Upgrade Permission & Manual Diff approval views, `unpinned_runner` badges, and Yield confirmation cards for Agent-staged packages.
- [x] 4.3 Add automated security and behavior tests covering forged signatures, rollback/freeze attempts, typosquatting rejection, isolated Fetcher confinement, `q.lock` tamper detection, Permission-Diff fail-closed gating, Trojan Source bidi rejection, and Agent-staged human confirmation.

## 5. Verification, PR Review & Archive Readiness
- [ ] 5.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just deny`, `just quality`, `just test`, and `apps/alan-gui` verification (`Operated runtime:` recorded explicitly).
- [ ] 5.2 Open PR, pass CI and `@codex review`.
- [ ] 5.3 After merge, sync delta specs into `openspec/specs/package-management-contract/spec.md` and `openspec/specs/alan-gui-pro-workbench/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-add-signed-quartermaster-remote-distribution/`.
