## 1. Implementation

- [ ] 1.1 #1827 Inventory and test production document owners, including control files, AgentFS, ProcFs, LLM, routes, branches, Host files, actors and views. Replace duplicate buffer logic. Compare direct and framed writes at the limit, past it and on offset overflow, short counts, zero writes and explicit empty writes. Preserve clone cleanup and LLM terminal errors.
- [ ] 1.2 #1834 After #1827 implement Discard and migrate all forwarders, Shell, SDK, exporters and custom clients. Prove both mixed-version failures and compatible reads with legacy fixtures. Exercise a valid prefix over TCP, Unix and Iroh with explicit commit, disconnect, failed framing, outer cancellation, double release and lost replies.
- [ ] 1.3 #1835 After #1834 cover walk/create reservation identity, delayed completion, fid reuse, duplicate open, remove, mode and lease rules, independent budgets and recovery after drop. Test shared servers, proxies and iOS cancellation. Extend the MountFs model and Rust conformance traces together.
- [ ] 1.4 #1836 Test empty and final reads, concurrent replay, reentrant observers, revocation, gaps, bounded Host events and audit history, short-lived Processes, exit results and durable evidence.
- [ ] 1.5 #1845 After #1830 and #1835 compare ordinary and latency-injected reads before and after batching. Record frames, bytes, peak memory and latency. Verify binary data, frame limits, dynamic files, short reads, directory shadowing, scan counts, refresh and cancellation.
- [ ] 1.6 #1846 After #1831, #1832, #1835 and #1836 consolidate equivalent slicing, forwarding and export code. Round-trip every public Code Mode error including TypeError. Verify each search option has an observable effect or retire it with compatibility evidence.
- [ ] 1.7 Cite two production callers per extraction, retired paths, per-file line changes and API and contract checks before deletion. Preserve editfs, StdioDriver, checkpoints and active event interfaces. Avoid a universal fid table, tree or forwarding macro.

## 2. Verification, review and archive

- [ ] 2.1 Run focused tests, formal-check, arch, dead-exports, openspec-check, quality and deterministic E2E. Report SHA, runtime, counts, omissions and risks per delivery PR for #1847.
- [ ] 2.2 Review current PR heads and CI, resolve findings and confirm each implementation has merged.
- [ ] 2.3 Sync both canonical specs after merge, validate and archive when all tasks are complete.
