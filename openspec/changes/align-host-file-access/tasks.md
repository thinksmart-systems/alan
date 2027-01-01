## 1. Host adapter and existing contracts

- [ ] 1.1 #1828 Share export rules and resolved root checks across reverse, local, cwd and JIT access. Cover aliases, redaction, text projection, concurrent discovery and explicit roots.
- [ ] 1.2 #1829 Preserve protected Git metadata identity and ordinary Git operations. Check actual system executable startup, reachable control and OS-denied network on macOS, with no silent skips.
- [ ] 1.3 #1830 Remove directory enumeration from stat, align Qids, check special files and read errors. Verify root, nested paths, multi-page reads, NFS, Shell, SDK, GUI, iOS and tool consumers.
- [ ] 1.4 #1830 Bound per-open listing and blocking work. Test unrelated fids, late operations, cancellation and revocation. Measure empty and large directories.

## 2. Lifetime and publication

- [x] 2.1 #1833 Enforce a verified read-only NFS lifetime or report unavailable. Bound requests, reap completed work and test errors, timeout, shutdown and owned mount cleanup.
- [ ] 2.2 #1838 Atomically update saved grants, address the configured live Host and cancel affected work. Test partial outcomes, derived leases and unrelated processes.
- [ ] 2.3 #1837 After #1830 and #1834, coordinate observed edits with exclusive publication. Test competing writes, external conflicts, errors and cleanup in both production adapters.

## 3. Verification and review

- [ ] 3.1 Record strict OpenSpec, targeted tests, quality checks, deterministic E2E, platform coverage and measurement results against the tested revision in #1847.
- [ ] 3.2 Review behavior and remaining platform limits in the delivery PRs and confirm merge.
- [ ] 3.3 After merge, sync the affected canonical specs, validate and archive when all tasks are complete.
