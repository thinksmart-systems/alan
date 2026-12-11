# Design: Cross-Platform MicroVM `ExecutionArena`

## Trust Boundary

| Plane | Components | Credentials & Network |
| --- | --- | --- |
| **Trusted Host** | `alan9 Kernel`, `Agent Execution Engine`, Policy/Budget, Rollout/Checkpoint, `memfs`, `routefs`, `Connection Service`, `githubfs`/`gdrivefs`/`mcp2fs` | Holds OAuth/API secrets and explicit `network_domains` egress |
| **Untrusted Arena (1 VM per Workstream)** | `bash`, compilers, test runners, package managers, untrusted scripts, optional third-party agent binaries | Zero host credentials; `--network none` by default; sees only CoW `/workspace`, project cache volume, and scoped `/mnt/*` via `aP` |

## `ArenaBackend` Trait (`crates/os-host`)

```rust
pub enum IsolationTier {
    MicroVmApple,
    MicroVmLibkrun,
    RootlessOci,
    HostNativeFallback,
}
```

- Selection order: probe Tier A (`apple/container` on macOS 26+ arm64, or `crun --krun`/`libkrun` on Linux with `/dev/kvm`), then Tier B (`crun`/`youki` rootless OCI on Linux), then Tier C (existing Seatbelt / Landlock).
- Every backend exposes `prepare_arena(spec)`, `exec_command(arena, cmd)`, and `teardown_arena(arena)` with explicit isolation tier reporting surfaced in `/proc/<pid>/status` and `Alan.app` Inspector `Context`.

## `aP over vsock` + `alan-guest-mount`

1. Before starting the arena, `AlanOsHost` creates a per-workstream scoped `aP` Unix socket bound to that workstream's narrowed `Namespace` (enforcing Phase 1 mount allowlists and `AgentActorView` write boundaries).
2. **macOS (`AppleContainerBackend`)**: launches `container run --network none -v <cow_dir>:/workspace -v <cache_dir>:/cache --publish-socket <scoped_ap.sock>:/run/alan/ap.sock ...`.
3. **Linux (`LibkrunBackend` / `RootlessOciBackend`)**: exposes `<scoped_ap.sock>` over `AF_VSOCK` or rootless bind-mount at `/run/alan/ap.sock` with `--network none`.
4. **Guest FUSE (`alan-guest-mount`)**: runs inside the Linux guest container (no macFUSE required on macOS host) and mounts `/run/alan/ap.sock` at `/mnt/alan` (with `/mnt/mem`, `/mnt/route`, `/mnt/metrics`, `/mnt/github`, `/mnt/gdrive`, `/mnt/mcp/*` projected according to the workstream's allowlist).

## Per-Project Dependency Cache Volumes

- Each bound project owns a dedicated cache volume under Alan's System Store (`caches/<project_key>/{cargo,pnpm,pip}`) mounted into `/cache` with standard env vars (`CARGO_HOME`, `PNPM_STORE_DIR`, `PIP_CACHE_DIR`) so per-workstream microVMs stay fast without leaking state across projects.
