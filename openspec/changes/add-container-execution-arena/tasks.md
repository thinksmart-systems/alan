# Tasks: `add-container-execution-arena`

> Apply the [entry conditions](proposal.md) before starting these tasks.

## 1. macOS execution and refusal
- [x] 1.1 Run an offline Rust task in a dedicated Apple microVM with a sanitized CoW workspace at `/workspace`, private scratch, no Host credentials and no direct network.
- [x] 1.2 Enforce the required minimum before execution and on recovery. Test missing virtualization and unmet sandbox requirements without native fallback.
- [ ] 1.3 Verify real guest execution, no network or credential access, unchanged source, teardown on success, failure and cancellation, and explicit Host promotion.

## 2. Scoped `aP` Socket & Linux Guest FUSE (`alan-guest-mount`)
- [x] 2.1 Implement per-workstream capability-scoped `aP` Unix socket export bound to the child's narrowed `Namespace`.
- [x] 2.2 Implement minimal static Linux `alan-guest-mount` binary mounting `/run/alan/ap.sock` via Linux `/dev/fuse` into container `/mnt/*` and `/agent/self`.
- [x] 2.3 Add contract tests verifying `read_only` / `read_write` / `NotFound` enforcement across the `aP` socket boundary.

## 3. Workstream integration and visibility
- [x] 3.1 Connect the scoped socket to the Apple guest and prove authorized `/mnt/metrics` and `/mnt/github` reads, omitted mounts and revocation from inside the VM.
- [x] 3.2 Report required and actual isolation, workspace mode and service scope in process status, TUI and the existing Inspector Context.
- [ ] 3.3 Verify sanitized read-only project dependency snapshots and private writable caches for Cargo, pnpm and pip under System Store.

## 4. Linux Container Backends (`LibkrunBackend` & `RootlessOciBackend`)
- [ ] 4.1 Implement `LibkrunBackend` (`crun --krun` / `libkrun` inside rootless userns) for KVM-capable Linux hosts.
- [ ] 4.2 Implement `RootlessOciBackend` (`crun` / `youki` + user/mount/pid/net namespaces + seccomp) for non-KVM Linux hosts.
- [ ] 4.3 Add Linux CI/integration tests verifying CoW workspace isolation, `--network none`, and `alan-guest-mount` `aP` round-trips.
- [ ] 4.4 Test revoked handles, cache poisoning isolation, sanitized inputs, teardown after failure and explicit output promotion.
- [ ] 4.5 Review duplication across working production paths. Cite two callers before extracting shared backend behavior, otherwise keep it local.

## 5. Delivery

- [ ] 5.1 Run applicable platform tests, record unsupported environments, validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 5.2 After implementation merges, sync verified requirements to canonical specs and archive only once all obligations are met.
