# Tasks

## 1. Contract review

- [ ] Review the read-only scope, negative controls and historical evidence.
- [ ] Confirm the delivery gates and obtain a separate implementation decision.

## 2. Implementation after approval

- [ ] Build the small offline replay and verify persona assembly against the pinned Host.
- [ ] Trace the existing watcher and Inbox owners. Specify any durable changes before coding them.
- [ ] Add explicit observation selection, merge verification and bounded caller inspection.
- [ ] Persist progress and reconcile duplicate or interrupted publication under the Workstream lease.
- [ ] Present one non-blocking proposal with scoped evidence and retain quiet coverage.

## 3. Verification

- [ ] Test positive, corrected, unrelated, renamed, unavailable and revoked targets offline.
- [ ] Exercise duplicate delivery across restart, concurrent observers, acknowledgement, stale results, partial visibility, cancellation and exhausted budgets.
- [ ] Run the explicit watcher with a fixture GitHub backend. Verify shutdown, absence of external writes and unchanged scheduled digests.
- [ ] Compare user steps against manual inspection. Report false alarms, misses, duplicate interruptions, calls, usage and incomplete coverage separately.
- [ ] Run strict OpenSpec validation, focused behavior tests and the repository quality gate.

## 4. Delivery

- [ ] Review the implementation PR and verify current-head CI and independent review.
- [ ] After implementation merges, sync only verified behavior to canonical specs and archive this change.
