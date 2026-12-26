## 1. Conformance work

- [ ] 1.1 Trace existing app mounts, peer revocation and lease reconnect against the delta. Reuse existing checks where sufficient.
- [ ] 1.2 Exercise an app-owned fixture through real aP file operations. Verify restart, local visibility, unavailable peer, denied import and mid-transfer revocation.
- [ ] 1.3 Exercise disjoint online windows and lost acknowledgements with an opt-in app. Verify a single applied record and no execution from imported data. Record any missing implementation separately.

## 2. Verification and closure

- [ ] 2.1 Run focused conformance tests, `just quality` and `just openspec-check`. State which paths used real peers.
- [ ] 2.2 Complete implementation review and CI against the current PR head.
- [ ] 2.3 After merge and conformance evidence, sync the delta to the existing capability and archive the change.
