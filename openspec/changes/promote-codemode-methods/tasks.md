## 1. Entry Gate Verification
- [ ] 1.1 Verify Phase 2 (`add-codemode-proposals-and-intelligence`) is merged, synced into canonical specs, and real personal usage demonstrates recurring `codemode` scripts worth replaying and promoting.

## 2. Evaluation Manifest & Offline Example Replay (`crates/tools`, `crates/alan`)
- [ ] 2.1 Persist compact, redacted `codemode` evaluation manifests (`script_sha256`, observed canonical input paths, taint status, proposal digests, stats) alongside durable Action evidence.
- [ ] 2.2 Implement `FixtureNamespace` and an offline replay/diff runner executing baseline and draft script revisions inside the confined QuickJS worker with zero live mounts, zero network, and zero LLM calls.
- [ ] 2.3 Add CLI `--json` inspection, example capture (with secret redaction and explicit expectation attribution), and local diff commands.
- [ ] 2.4 Add automated tests covering offline replay determinism, secret redaction during capture, and missing-input gap reporting.

## 3. Quartermaster `Package` Promotion (`crates/service-manager`, `crates/alan`)
- [ ] 3.1 Extend Quartermaster composable `Package` (`commands` facet) to represent revision-pinned promoted `codemode` scripts and optional bundled regression examples without adding a second package store.
- [ ] 3.2 Route execution of promoted `codemode` methods through the existing confined worker, Host `aP` broker, and `ToolExecutionObservations` taint ledger under the caller's live Process authority.
- [ ] 3.3 Add integration tests verifying zero install-time authority widening, Permission-Diff gating on upgrades, missing-mount fail-closed rejection, and taint propagation for promoted methods.

## 4. Measured Conditional Worker Pool (`crates/tools`, Optional)
- [ ] 4.1 Benchmark subprocess startup latency against real Phase 1–2 workloads; implement a fresh-VM confined worker pool with mandatory kill-on-taint/error/OOM/timeout teardown only if benchmarks show material savings.

## 5. Verification, PR Review & Archive Readiness
- [ ] 5.1 Run `just openspec-check`, `just fast-check`, `just arch`, `just deny`, `just guard-no-python`, `just quality`, and integration tests.
- [ ] 5.2 Open focused PR(s) with explicit `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 5.3 After merge, sync delta specs into `openspec/specs/ap-codemode/spec.md` and `openspec/specs/package-management-contract/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-promote-codemode-methods/`.
