# Tasks: `add-container-execution-arena`

> Apply the [entry conditions](proposal.md) before starting these tasks.

## 1. Unified `ArenaBackend` Abstraction (`crates/os-host`)
- [ ] 1.1 Define `ArenaBackend`, `ArenaSpec`, `ArenaHandle`, and `IsolationTier` in `crates/os-host`, wrapping existing Seatbelt/Landlock as `HostNativeBackend` (Tier C).
- [ ] 1.2 Surface active `IsolationTier`, workspace mode, and mounted `/mnt/*` services in process status so TUI and `Alan.app` Inspector display real isolation state.
- [ ] 1.3 Wire sanitized dependency snapshots and private writable cache provisioning (`cargo`, `pnpm`, `pip`) under System Store.

## 2. Scoped `aP` Socket & Linux Guest FUSE (`alan-guest-mount`)
- [ ] 2.1 Implement per-workstream capability-scoped `aP` Unix socket export bound to the child's narrowed `Namespace`.
- [ ] 2.2 Implement minimal static Linux `alan-guest-mount` binary mounting `/run/alan/ap.sock` via Linux `/dev/fuse` into container `/mnt/*` and `/agent/self`.
- [ ] 2.3 Add contract tests verifying `read_only` / `read_write` / `NotFound` enforcement across the `aP` socket boundary.

## 3. macOS Apple Containers Backend (`AppleContainerBackend`)
- [ ] 3.1 Implement `AppleContainerBackend` invoking `apple/container` CLI with `--network none`, `VirtioFS` CoW `/workspace` mount, optional read-only `/cache`, and `--publish-socket <scoped_ap.sock>:/run/alan/ap.sock`.
- [ ] 3.2 Add minimum enforcement and refusal tests for unavailable virtualization, insecure recovery and unmet native requirements.
- [ ] 3.3 Add macOS E2E verification (gated when `apple/container` is installed) proving network isolation, zero host credentials, and working `/mnt/metrics` + `/mnt/github` access from inside the microVM.

## 4. Linux Container Backends (`LibkrunBackend` & `RootlessOciBackend`)
- [ ] 4.1 Implement `LibkrunBackend` (`crun --krun` / `libkrun` inside rootless userns) for KVM-capable Linux hosts.
- [ ] 4.2 Implement `RootlessOciBackend` (`crun` / `youki` + user/mount/pid/net namespaces + seccomp) for non-KVM Linux hosts.
- [ ] 4.3 Add Linux CI/integration tests verifying CoW workspace isolation, `--network none`, and `alan-guest-mount` `aP` round-trips.
- [ ] 4.4 Test revoked handles, cache poisoning isolation, sanitized inputs, teardown after failure and explicit output promotion.

## 5. Delivery

- [ ] 5.1 Run applicable platform tests, record unsupported environments, validate OpenSpec and quality, pass CI and resolve review on the final implementation commit.
- [ ] 5.2 After implementation merges, sync verified requirements to canonical specs and archive only once all obligations are met.
