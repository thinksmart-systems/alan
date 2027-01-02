## 1. Entry Gate Verification
- [x] 1.1 Verify Phase 2 (`add-codemode-proposals-and-intelligence`) is merged, synced into canonical `openspec/specs/ap-codemode/spec.md`, and real personal usage confirms recurring async `aP` TypeScript `codemode` scripts warrant offline replay and Quartermaster promotion (noting `#1819` native `nshs` TypeScript VM and `#1850` `keep_command` + `check_command` pure-file proposals are already shipped on `main`).

## 2. Slice 3A: Evaluation Manifest & Offline Example Replay (`crates/tools`, `crates/alan`)
- [x] 2.1 Persist compact, redacted `codemode` Action Evaluation Manifests (`script_sha256`, observed canonical `aP` input paths, taint status, proposal digests, stats) alongside durable Action evidence without duplicating raw file payloads or exposing secrets/Host paths.
- [x] 2.2 Implement read-only `FixtureNamespace` and an offline replay/diff runner checking and executing baseline and draft async `aP` TypeScript `codemode` revisions inside the ephemeral OS-confined native `nshs` TypeScript VM worker with zero live mounts, zero network, and zero LLM inference.
- [x] 2.3 Add CLI `--json` parity commands for manifest inspection, `Example` capture (with secret redaction, missing-input gap reporting, and explicit `supplied_by` expectation attribution), and local structural diff comparison.
- [x] 2.4 Add behavior tests covering offline replay determinism on the native `nshs` TypeScript VM, secret redaction during capture, missing-input gap reporting, and TypeScript type-check failure before fixture I/O.

## 3. Slice 3B: Quartermaster `Package` (`commands` Facet) Promotion & `q.lock` Pinning (`crates/service-manager`, `crates/alan`)
- [ ] 3.1 Extend Quartermaster composable `Package` (`schema_version = 2`, `commands` facet) and `q.lock` pinning to represent revision-pinned promoted `codemode` TypeScript scripts (closing the installation/persistence gap from `#1850` checked proposals and supporting verified async `aP` scripts) plus optional bundled regression `examples/` via the existing Package Service with zero second store.
- [ ] 3.2 Route execution of promoted `codemode` methods through the existing ephemeral OS-confined native `nshs` TypeScript VM worker, Host `aP` broker, and `ToolExecutionObservations` taint ledger under the caller's live Process namespace, grants, and active policy.
- [ ] 3.3 Add integration tests verifying zero install-time authority widening, `Capability Bill` / `Permission-Diff` gating on capability-expanding upgrades, `q.lock` content-hash pinning (editing the originating file does not alter an installed revision), missing-mount fail-closed rejection (`NotFound` / `CODEMODE_PATH_DENIED`), and taint propagation for promoted methods.

## 4. Verification, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just fast-check`, `just arch`, `just deny`, `just guard-no-python`, `just quality`, and integration tests.
- [ ] 4.2 Open focused PR(s) with explicit `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/ap-codemode/spec.md` and `openspec/specs/package-management-contract/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-promote-codemode-methods/`.
