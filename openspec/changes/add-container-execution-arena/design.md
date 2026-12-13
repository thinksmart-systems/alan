# Design: Cross-Platform MicroVM `ExecutionArena`

## Trust Boundary

| Plane | Components | Credentials & Network |
| --- | --- | --- |
| **Trusted Host** | `alan9 Kernel`, `Agent Execution Engine`, Policy/Budget, Rollout/Checkpoint, `memfs`, `routefs`, `Connection Service`, `githubfs`/`gdrivefs`/`mcp2fs` | Holds OAuth/API secrets and explicit `network_domains` egress |
| **Untrusted guest** | `bash`, compilers, test runners, package managers, untrusted scripts, optional third-party agent binaries | Zero host credentials and no direct network access. Receives only CoW `/workspace`, optional read-only dependency cache, and scoped `/mnt/*` via `aP` |

## `ArenaBackend` Trait (`crates/os-host`)

```rust
pub enum IsolationTier {
    MicroVmApple,
    MicroVmLibkrun,
    RootlessOci,
    HostNative,
}
```

Resolve the effective minimum from Host policy, workload risk and explicit request. Select within those constraints. Trusted work can run in the native OS sandbox. Rootless OCI shares the kernel. Require a microVM for untrusted builds and third-party agents. A CoW workspace protects original bytes, independent of execution isolation and service grants. Verify actual backend and enforcement before admitting work, including on recovery. Fail closed on a missing requirement. The existing path guard and any explicit Host-account posture remain subject to `os-sandbox-enforcement`. Neither satisfies a request for VM isolation. Treat backend names, versions and flags below as candidates until demonstrated on the target platform.

- Every backend exposes `prepare_arena(spec)`, `exec_command(arena, cmd)`, and `teardown_arena(arena)` with explicit isolation tier reporting surfaced in `/proc/<pid>/status` and `Alan.app` Inspector `Context`.

## `aP over vsock` + `alan-guest-mount`

1. Before starting the arena, `AlanOsHost` creates a per-workstream scoped `aP` Unix socket bound to that workstream's narrowed `Namespace` (enforcing Phase 6 mount allowlists and `AgentActorView` write boundaries).
2. **macOS (`AppleContainerBackend`)**: launches `container run --network none -v <cow_dir>:/workspace -v <vetted_cache>:/cache:ro --publish-socket <scoped_ap.sock>:/run/alan/ap.sock ...`.
3. **Linux (`LibkrunBackend` / `RootlessOciBackend`)**: exposes `<scoped_ap.sock>` over `AF_VSOCK` or rootless bind-mount at `/run/alan/ap.sock` with `--network none`.
4. **Guest FUSE (`alan-guest-mount`)**: runs inside the Linux guest container (no macFUSE required on macOS host) and mounts `/run/alan/ap.sock` at `/mnt/alan` (with `/mnt/mem`, `/mnt/route`, `/mnt/metrics`, `/mnt/github`, `/mnt/gdrive`, `/mnt/mcp/*` projected according to the workstream's allowlist).

## Per-Project Dependency Cache Volumes

Use only optional sanitized read-only dependencies scoped by project, toolchain and trust. Writable caches are private per run. Never mount home directories, credential stores or shared writable caches. Exclude secrets from workspace inputs. Revoke sockets and handles on cancellation, failure and teardown. Review output diffs separately through the Host.
