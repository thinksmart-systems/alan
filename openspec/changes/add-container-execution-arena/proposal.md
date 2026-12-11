# Proposal: Cross-Platform MicroVM `ExecutionArena` (Apple Containers + Linux `libkrun`/`crun` + `aP over vsock`)

## Why

Alan's current OS sandboxes (macOS Seatbelt and Linux Landlock/bwrap) share the host kernel, making long-running autonomous builds, untrusted package installs, and third-party agent binaries harder to isolate cleanly. At the same time, naive container integration that moves the Agent Engine and API keys inside a container breaks `alan9` shared namespaces and puts policy enforcement, rollout evidence, and credentials inside the untrusted blast radius.

## What Changes

- **Host-Trusted Control Plane + Per-Workstream `ExecutionArena`**: Keep `alan9 Kernel`, `Agent Execution Engine`, Policy/Rollout, `memfs`, `routefs`, and `Connection Service` credentials on the Host; execute untrusted tool commands and third-party agent binaries inside dedicated, network-disabled (`--network none`), credential-free microVMs or rootless containers.
- **Data & Control Plane Bridges**:
  - Mount each workstream's Tier-3 CoW workspace (`clonefile(2)` / `FICLONE`) at `/workspace` via `VirtioFS` (or rootless bind-mount), plus a per-project persistent package-cache volume (`cargo`, `pnpm`, `pip`).
  - Project the workstream's capability-scoped `aP` Unix socket into `/run/alan/ap.sock` via `apple/container --publish-socket` (over `vsock`) or Linux `AF_VSOCK` / bind-mount, and mount it inside the Linux guest via a minimal static `alan-guest-mount` FUSE binary so container processes read/write `/mnt/*` and `/agent/self` as ordinary POSIX files while all OAuth/API credentials and network egress stay on the Host.
- **Unified `ArenaBackend` Trait (`crates/os-host`)**:
  - **Tier A (macOS 26+ Apple Silicon)**: `AppleContainerBackend` (`apple/container`, 1-VM-per-workstream).
  - **Tier A (Linux KVM)**: `LibkrunBackend` (`crun --krun` / `libkrun` inside rootless userns).
  - **Tier B (Linux without KVM)**: `RootlessOciBackend` (`crun` / `youki` + namespaces + seccomp).
  - **Tier C (Fallback)**: Existing `HostNativeBackend` (Seatbelt / Landlock) when container runtimes are unavailable or for lightweight read-only commands.

## Impact

- Affected crates: `crates/os-host`, `crates/tools`, `crates/agent-engine`, `crates/ap`, new helper binary `alan-guest-mount` (Linux static guest FUSE bridge), and `apps/alan-gui` (Inspector isolation tier display).
- Architectural authority: [ADR-0067](../../../docs/adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md).
