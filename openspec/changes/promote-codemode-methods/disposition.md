# Disposition

[Phase 6.5](../archive/2027-01-02-edit-live-evaluations/proposal.md) consumes already checked pure results. It does not depend on or authorize asynchronous replay or publication.

Gated on Phase 2 (`add-codemode-proposals-and-intelligence`) and ADR-0077
return-path readiness. Do not begin implementation until Phase 2 is merged,
synced into canonical `openspec/specs/ap-codemode/spec.md`, and live usage
confirms recurring async `aP` TypeScript `codemode` scripts warrant offline
replay and Quartermaster promotion.

Reconciled against `origin/main` (`#1819` native `nshs` TypeScript VM; `#1850`
`keep_command` + `check_command` pure-file checked proposals): Phase 3 stays
scoped strictly to Slice 3A (Action Evaluation Manifests + `FixtureNamespace`
offline replay for async `aP` TypeScript scripts) and Slice 3B (Quartermaster
`q` `commands` promotion + `q.lock` pinning).
