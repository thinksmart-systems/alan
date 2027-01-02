# Disposition

**Unlocked for Phase 3 Slices 3A & 3B (Phase 2 prerequisite satisfied).**

[Phase 6.5](../archive/2027-01-02-edit-live-evaluations/proposal.md) consumed already checked pure results. [Phase 7](../program-live-surfaces/design.md) records `EffectClass` metadata to keep frozen observations separate from live `alan.llm.decide` and `alan.mcp.callReadOnly` calls; async replay and Quartermaster `q` publication remain owned by Slices 3A and 3B below.

Phase 2 ([`add-codemode-proposals-and-intelligence`](../archive/2027-01-02-add-codemode-proposals-and-intelligence/verification.md))
has been merged onto `origin/main` (`#1795` `9e66c18ad` Slice 2A
`Compute -> Propose` with taint-flush-before-dispatch and `mcp2fs`
`effect_id`/`schema_revision` validation; `#1858` `579dbe027` Slice 2B
budgeted `alan.llm.decide` and strictly read-only `alan.mcp.callReadOnly`),
synced into canonical `openspec/specs/ap-codemode/spec.md` and
`openspec/specs/mcp2fs-and-metrics-fileserver/spec.md`, and archived under
`openspec/changes/archive/2027-01-02-add-codemode-proposals-and-intelligence/`.

Reconciled against `origin/main` (`#1819` native `nshs` TypeScript VM; `#1850`
`keep_command` + `check_command` pure-file checked proposals): Phase 3
implementation is unlocked strictly for Slice 3A (Action Evaluation Manifests +
`FixtureNamespace` offline replay for async `aP` TypeScript scripts) and
Slice 3B (Quartermaster `q` `commands` promotion + `q.lock` pinning). Note:
live paid LLM dogfooding rollout telemetry for Phase 2 remains unchecked in
Phase 2 `verification.md` and is tracked as operational follow-up rather than a
blocking build gate for deterministic Phase 3 slices.
