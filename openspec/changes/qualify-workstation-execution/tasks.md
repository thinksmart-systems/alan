## 1. Implement and verify each owner

- [x] 1.1 #1839 Exercise the persistent VM through aP. Check command and parent Process files, TUI, GUI, rollout replay, nonzero exit, refusal and cancellation. Verify sanitized doctor output and backend timing.
- [x] 1.2 #1840 After #1828 and #1829 run offline Cargo check and test from a member under Seatbelt. Check output paths, explicit and missing sccache, pnpm stores, unavailable tools and denied network. Compare env wrappers, global options, line endings and nested commands. Document retired parsing.
- [x] 1.3 #1841 After #1828 and #1839 provision explicit Rust and Git fixtures in Linux CI. Exercise supported, restricted and unavailable environments. Count probes and compare doctor with actual launches and effects.
- [x] 1.4 #1842 Test ordinary, linked, non-Git and fallback inputs offline. Check Git state, cache retention, edits preserving metadata, conflicts, cancellation, restart from the sync journal and cleanup of proven orphans.
- [x] 1.5 #1843 Use a real Linux FUSE mount for paged listings, UID, GID, execute bits, denied writes, parallel requests, forget, close, transport errors, revocation, cancellation and teardown. Record device prerequisites.
- [ ] 1.6 #1844 After #1839, #1842 and #1843 verify that build and release use the same artifacts, embedded helpers and dependencies. Run offline Rust tests on Apple Container, Linux OCI, Linux KVM and AlanOS where supported. Exercise missing inputs, nonzero exit, cancellation and cleanup.

## 2. Verify the integrated candidate

- [x] 2.1 #1847 Collect the results of #1833, #1837, #1838, #1840, #1841, #1844, #1845 and #1846 and their dependencies on one SHA. Run affected tests, `just quality`, `just formal-check`, `just openspec-check` and `just e2e`. Verify J1–J6 counts and skips in `target/harness/e2e/receipt.json`.
- [ ] 2.2 Report macOS App, Linux App and AlanOS separately. Run matched ABBA search and CoW trials. Separate native and fallback cloning. Record clone time, first usable build, copied and hashed bytes, physical writes and measurement limitations. The [measurements](evidence.md) include the process write counter. Physical device totals remain unavailable.
- [ ] 2.3 Run `just eval --dry-run`. Require explicit opt-in and budget for real Eval. For #1824 require zero hard redlines, at least 90% passing and at most a five percentage point drop against comparable evidence from `58bdf34b9`. Leave missing evaluation or baseline pending. Keep the prior Stable comparison separate.

## 3. Review and archive

- [ ] 3.1 Record operated runtime, SHA, counts, uncovered cases and residual risks per PR. Complete required review and CI before merge.
- [ ] 3.2 After implementation merges and qualification completes, sync all four deltas into canonical specs, validate and archive the change.
